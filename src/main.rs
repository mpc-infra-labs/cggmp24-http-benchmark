mod network;

use cggmp24::supported_curves::Secp256k1;
use cggmp24::{
    aux_info_gen,
    key_refresh::PregeneratedPrimes,
    key_share::KeyShare,
    keygen::KeygenBuilder,
    security_level::SecurityLevel128,
    signing::{DataToSign, PartialSignature, SigningBuilder},
    ExecutionId,
};
use clap::Parser;
use futures::{SinkExt, StreamExt};
use reqwest::Client; // [Add] Shared HTTP client
use round_based::party::MpcParty;
use sha2::digest::typenum::U32;
use sha2::digest::{FixedOutput, HashMarker, Output, OutputSizeUser, Reset, Update};
use sha2::Digest;
use std::fs::OpenOptions;
use std::io::Write;
use std::time::Instant;

// [ run.sh ]
//       |
//       +-- Start [ Server process ] (message relay)
//       |
//       +-- Start [ Party 0 process ] <--> [ Tokio runtime ] <--> [ send/recv tasks ]
//       |                                  ^
//       +-- Start [ Party 1 process ] <-----+ (exchange over HTTP)
//       |                                  v
//       +-- Start [ Party N process ] <--> [ Tokio runtime ] <--> [ send/recv tasks ]

// [ Logic flow ]
// 1) Each party performs local computation.
// 2) Outgoing protocol messages are pushed into Sink and posted to the server.
// 3) Background polling fetches remote messages and feeds protocol Stream.
// 4) Once enough messages are collected, protocol continues next round or combine.


#[derive(Parser, Debug)]
struct Args {
    #[arg(long)]
    party_id: u16, // Current party ID (0, 1, 2...)

    #[arg(long)]
    n: u16, // Total number of parties

    #[arg(long, default_value = "http://10.10.20.36:3000")]
    server: String,

    #[arg(long)]
    t: Option<u16>, // Minimum signers (threshold). Defaults to n, e.g. 3-of-5 => 3.

    #[arg(long)]
    gen_primes_only: bool,

    #[arg(long, default_value = "default")]
    run_id: String,
}

#[derive(Clone, Default)]
struct PrecomputedHash([u8; 32]);

impl Update for PrecomputedHash {
    fn update(&mut self, _data: &[u8]) {}
}
impl OutputSizeUser for PrecomputedHash {
    type OutputSize = U32;
}
impl FixedOutput for PrecomputedHash {
    fn finalize_into(self, out: &mut Output<Self>) {
        out.copy_from_slice(&self.0);
    }
}
impl HashMarker for PrecomputedHash {}
impl Reset for PrecomputedHash {
    fn reset(&mut self) {}
}

fn record_perf(
    run_id: &str,
    party_id: u16,
    n: u16,
    t: u16,
    phase: &str,
    duration: std::time::Duration,
) {
    // Use one file per party to avoid concurrent write corruption.
    let file_path = format!("perf_metrics_{}_p{}.csv", run_id, party_id);
    let is_new = !std::path::Path::new(&file_path).exists();

    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(file_path)
        .expect("Failed to open perf file");

    // Write CSV header for a new file.
    if is_new {
        let _ = file.write_all(b"timestamp,party_id,n,t,phase,duration_ms,duration_min\n");
    }

    // Current timestamp
    let timestamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    // Convert duration to minutes
    let duration_min = duration.as_secs_f64() / 60.0;

    let line = format!(
        "{},{},{},{},{},{},{:.4}\n",
        timestamp,
        party_id,
        n,
        t,
        phase,
        duration.as_millis(),
        duration_min
    );
    file.write_all(line.as_bytes())
        .expect("Failed to write perf data");
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();

    // [Modified] Treat t as minimum signer count.
    // If not provided, default to all parties (n).
    let t = args.t.unwrap_or(args.n);

    // Run core protocol and capture failures for metrics logging.
    if let Err(e) = run_protocol(&args, t).await {
        record_perf(&args.run_id, args.party_id, args.n, t, "FAIL_CRASH", std::time::Duration::from_secs(0));
        eprintln!("[CRITICAL] Party {} failed with error: {:?}", args.party_id, e);
        return Err(e);
    }

    Ok(())
}

async fn run_protocol(args: &Args, t: u16) -> anyhow::Result<()> {
    // Prefer loading pregenerated primes to avoid CPU spikes.
    let primes_path = format!("primes_p{}.json", args.party_id);
    let (pregenerated_primes, primes_duration) = if let Ok(content) = std::fs::read_to_string(&primes_path) {
        println!("[Aux] Loading pregenerated primes from {}...", primes_path);
        (serde_json::from_str(&content)?, std::time::Duration::from_secs(0))
    } else {
        println!("[Aux] Generating primes (this may take a while)...");
        let start_primes = Instant::now();
        let p = PregeneratedPrimes::<SecurityLevel128>::generate(&mut rand::rngs::OsRng);
        let duration = start_primes.elapsed();
        
        // Persist for next run
        let json = serde_json::to_string(&p)?;
        std::fs::write(&primes_path, json)?;
        (p, duration)
    };

    println!("[Aux] Primes generated in {:.2?}!", primes_duration);
    record_perf(
        &args.run_id,
        args.party_id,
        args.n,
        t,
        "primes",
        primes_duration,
    );

    if args.gen_primes_only {
        return Ok(());
    }

    println!(
        "=== Party {}/{} Started (Threshold t={}) ===",
        args.party_id, args.n, t
    );

    // Phase 1: setup network for DKG
    let eid_dkg = ExecutionId::new(args.run_id.as_bytes());

    // [Add] Create shared HTTP client with connection pooling.
    let client = Client::builder()
        .timeout(std::time::Duration::from_secs(300)) // 5-minute timeout
        .pool_idle_timeout(std::time::Duration::from_secs(90)) // keep idle connections
        .build()?;

    // Create DKG transport channel
    let (dkg_incoming, dkg_outgoing) = network::make_http_channel(
        &client,
        &args.server,
        &format!("{}-dkg", args.run_id),
        args.party_id,
    );

    println!("[DKG] Starting Key Generation...");
    let start_dkg = Instant::now();

    let dkg_party = MpcParty::connected((dkg_incoming, dkg_outgoing));
    // Phase 2: run DKG
    let core_share =
        KeygenBuilder::<Secp256k1, SecurityLevel128>::new(eid_dkg, args.party_id, args.n)
            .set_threshold(t) // t is minimum signers
            .start(&mut rand::rngs::OsRng, dkg_party)
            .await?;

    let dkg_duration = start_dkg.elapsed();
    println!("[DKG] Completed in {:.2?}!", dkg_duration);
    record_perf(&args.run_id, args.party_id, args.n, t, "dkg", dkg_duration);

    // Phase 3: run Aux Info Generation
    println!("[Aux] Starting Aux Info Generation (this may take a while)...");
    let start_aux = Instant::now();
    let aux_eid_str = format!("{}-aux", args.run_id);
    let eid_aux = ExecutionId::new(aux_eid_str.as_bytes());
    let (aux_incoming, aux_outgoing) = network::make_http_channel(
        &client,
        &args.server,
        &format!("{}-aux", args.run_id),
        args.party_id,
    );
    let aux_party = MpcParty::connected((aux_incoming, aux_outgoing));

    let aux_info =
        aux_info_gen::<SecurityLevel128>(eid_aux, args.party_id, args.n, pregenerated_primes)
            .start(&mut rand::rngs::OsRng, aux_party)
            .await?;
    let aux_duration = start_aux.elapsed();
    println!("[Aux] Completed in {:.2?}!", aux_duration);
    record_perf(&args.run_id, args.party_id, args.n, t, "aux", aux_duration);

    let key_share = KeyShare::from_parts((core_share, aux_info))?;

    let pubkey = key_share.shared_public_key;
    let pubkey_bytes = pubkey.to_bytes(false); // Uncompressed: 0x04 + 64 bytes
    let _pubkey_hex = hex::encode(&pubkey_bytes[1..]); // Drop 0x04

    // ========================================================================
    // Ethereum Address Derivation & Transaction Logic, verfied
    // ========================================================================

    // if args.party_id == 0 {
    //     println!("\n========================================================================");
    //     println!("Public Key: 0x{}", pubkey_hex);
    //     println!("========================================================================\n");
    // }

    // 2. Hardcoded Nonce & Gas Price for Benchmark Consistency
    // Using RPC here causes race conditions where parties get different gas prices
    // and thus try to sign different hashes, causing the protocol to abort.
    let nonce = 0u64;
    let gas_price = 10_000_000_000u64; // 10 Gwei

    // 3. Construct Transaction (Legacy)
    // To: 0x945ffa853f241ee857353cf4ffce0c338377e5d3
    // Value: 0.0001 ETH = 100000000000000 Wei
    let to_addr = hex::decode("945ffa853f241ee857353cf4ffce0c338377e5d3").unwrap();
    let value = 100000000000000u64;
    let gas_limit = 21000u64;
    let chain_id = 11155111u64; // Sepolia

    // RLP Encode for Signing: [nonce, gasPrice, gasLimit, to, value, data, chainId, 0, 0]
    let mut rlp_stream = Vec::new();
    rlp_stream.extend(rlp_encode_u64(nonce));
    rlp_stream.extend(rlp_encode_u64(gas_price));
    rlp_stream.extend(rlp_encode_u64(gas_limit));
    rlp_stream.extend(rlp_encode_bytes(&to_addr));
    rlp_stream.extend(rlp_encode_u64(value));
    rlp_stream.extend(rlp_encode_bytes(&[])); // Data
    rlp_stream.extend(rlp_encode_u64(chain_id));
    rlp_stream.extend(rlp_encode_u64(0));
    rlp_stream.extend(rlp_encode_u64(0));

    let rlp_encoded = encode_list(&rlp_stream);
    let _rlp_hex = hex::encode(&rlp_encoded);

    // 4. Hash Transaction (SHA256 for demo simplicity, avoiding extra Keccak dep)
    let tx_hash_bytes = sha2::Sha256::digest(&rlp_encoded).to_vec();
    let _tx_hash_hex = hex::encode(&tx_hash_bytes);

    // if args.party_id == 0 {
    //     println!("[Tx] Nonce: {}", nonce);
    //     println!("[Tx] Gas Price: {} wei", gas_price);
    //     println!("[Tx] Hash to Sign: {}", tx_hash_hex);
    // }

    // Phase 4: prepare signing (presigning + final signing)
    // Demo signer set: parties in range [0, t).
    let signers: Vec<u16> = (0..t).collect();

    if !signers.contains(&args.party_id) {
        println!("[Sign] Not a signer, exiting.");
        record_perf(&args.run_id, args.party_id, args.n, t, "sign_skipped", std::time::Duration::from_secs(0));
        return Ok(());
    }

    println!(
        "[Sign] Starting Signing session with signers: {:?}",
        signers
    );

    // Convert Hash to Scalar for Signing
    let mut hasher = PrecomputedHash::default();
    hasher.0.copy_from_slice(&tx_hash_bytes);
    let data_to_sign = DataToSign::from_digest(hasher);

    // --- Stage 1: Presigning (message-independent, most expensive) ---
    // This stage jointly generates ephemeral nonce material in a distributed way.
    // Multiple rounds and ZK proofs are required to prevent malicious nonce bias,
    // which could otherwise leak private key information from final signatures.
    println!("[Sign] Phase 1: Starting Pre-signing...");
    let presign_eid_str = format!("{}-presign", args.run_id);
    let eid_presign = ExecutionId::new(presign_eid_str.as_bytes());
    let (presign_incoming, presign_outgoing) = network::make_http_channel(
        &client,
        &args.server,
        &format!("{}-presign", args.run_id),
        args.party_id,
    );
    let presign_party = MpcParty::connected((presign_incoming, presign_outgoing));

    let start_presign = Instant::now();
    // generate_presignature returns a tuple; destructure it.
    let (presignature, presig_public) = SigningBuilder::<Secp256k1, SecurityLevel128>::new(
        eid_presign,
        args.party_id,
        &signers,
        &key_share,
    )
    .generate_presignature(&mut rand::rngs::OsRng, presign_party)
    .await?;
    let presign_duration = start_presign.elapsed();
    println!("[Sign] Pre-signing completed in {:.2?}!", presign_duration);
    record_perf(
        &args.run_id,
        args.party_id,
        args.n,
        t,
        "presign",
        presign_duration,
    );

    // --- Stage 2: Final signing (message-bound, fast) ---
    println!("[Sign] Phase 2: Starting Final Signing...");
    // [Note] This phase is already near-optimal: one broadcast round.
    let sign_eid_str = format!("{}-sign", args.run_id);
    let (mut sign_incoming, mut sign_outgoing) =
        network::make_http_channel(&client, &args.server, &sign_eid_str, args.party_id);

    let start_sign = Instant::now();

    // 1) Generate local partial signature
    let my_partial_signature = presignature.issue_partial_signature(data_to_sign);

    // 2) Broadcast local partial signature
    use round_based::{MessageDestination, Outgoing};
    sign_outgoing
        .send(Outgoing {
            recipient: MessageDestination::AllParties,
            msg: my_partial_signature.clone(),
        })
        .await?;

    // 3) Collect all partial signatures (including self), then align order with `signers`
    let mut partial_signatures_map = std::collections::BTreeMap::new();
    partial_signatures_map.insert(args.party_id, my_partial_signature);

    while partial_signatures_map.len() < t as usize {
        match sign_incoming.next().await {
            Some(Ok(msg)) => {
                // Identity filtering:
                // only accept partial signatures from the expected signer set.
                if signers.contains(&msg.sender) {
                    partial_signatures_map.insert(msg.sender, msg.msg);
                } else {
                    println!("[Sign] Ignored unexpected signature from Party {}", msg.sender);
                }
            }
            Some(Err(e)) => return Err(e.into()),
            None => anyhow::bail!("Network stream closed before receiving all signatures"),
        }
    }

    // Extract signatures in signer-list order; required for successful combine.
    let partial_signatures: Vec<_> = signers
        .iter()
        .map(|id| partial_signatures_map.get(id).cloned().unwrap())
        .collect();

    // 4) Combine partial signatures into the final signature.
    // [No extra commit-reveal round]
    //
    // Why this is efficient:
    // 1) Traditional protocols often require extra commit-reveal rounds.
    // 2) CGGMP24 verifies consistency locally using presigning public data.
    //
    // `combine` performs verification internally (pseudo-code):
    // for (sig, commitment) in partial_signatures.zip(presig_public.commitments) {
    //     // commitment corresponds to PresignaturePublicData
    //     // and binds each partial signature to presigning commitments.
    //     if !verify(sig, commitment) { return Error; }
    // }
    //
    // So the safety checks are cryptographic and local, not extra network logic.
    let signature = PartialSignature::combine(
        &partial_signatures,
        &presig_public,
        data_to_sign,
    )
        .ok_or_else(|| anyhow::anyhow!("Signature verification failed! Someone sent a malicious partial signature."))?;

    let sign_duration = start_sign.elapsed();
    println!("[Sign] Completed in {:.2?}!", sign_duration);
    record_perf(
        &args.run_id,
        args.party_id,
        args.n,
        t,
        "sign",
        sign_duration,
    );

    if args.party_id == 0 {
        let r = signature.r.to_be_bytes();
        let s = signature.s.to_be_bytes();

        // Construct Signed RLP (EIP-155)
        // v = ChainID * 2 + 35 + recovery_id
        // Since we don't have easy recovery logic here, we print both candidates.
        // Usually it's 0 or 1.
        for recid in 0..2 {
            let v = chain_id * 2 + 35 + recid;

            let mut signed_rlp = Vec::new();
            signed_rlp.extend(rlp_encode_u64(nonce));
            signed_rlp.extend(rlp_encode_u64(gas_price));
            signed_rlp.extend(rlp_encode_u64(gas_limit));
            signed_rlp.extend(rlp_encode_bytes(&to_addr));
            signed_rlp.extend(rlp_encode_u64(value));
            signed_rlp.extend(rlp_encode_bytes(&[]));
            signed_rlp.extend(rlp_encode_u64(v));
            signed_rlp.extend(rlp_encode_bytes(&r));
            signed_rlp.extend(rlp_encode_bytes(&s));

            let final_rlp = encode_list(&signed_rlp);
            println!(
                "\n[Signed Tx Candidate (v={})] 0x{}",
                v,
                hex::encode(final_rlp)
            );
        }
        println!("\nCopy one of the above hex strings and broadcast it via https://sepolia.etherscan.io/pushTx");
    }

    // Give async network tasks time to flush final POST requests.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    Ok(())
}

// Helper: Minimal RLP Encoder
fn rlp_encode_u64(val: u64) -> Vec<u8> {
    if val == 0 {
        return vec![0x80];
    }
    let bytes = val.to_be_bytes();
    let skip = bytes.iter().position(|&x| x != 0).unwrap_or(8);
    let data = &bytes[skip..];
    if data.len() == 1 && data[0] < 0x80 {
        return vec![data[0]];
    }
    let mut res = vec![0x80 + data.len() as u8];
    res.extend_from_slice(data);
    res
}
fn rlp_encode_bytes(data: &[u8]) -> Vec<u8> {
    if data.len() == 1 && data[0] < 0x80 {
        return vec![data[0]];
    }
    let mut res = vec![0x80 + data.len() as u8];
    res.extend_from_slice(data);
    res
}
fn encode_list(data: &[u8]) -> Vec<u8> {
    let mut res = vec![];
    if data.len() < 56 {
        res.push(0xc0 + data.len() as u8);
    } else {
        let len_bytes = data.len().to_be_bytes();
        let skip = len_bytes.iter().position(|&x| x != 0).unwrap_or(8);
        let len_data = &len_bytes[skip..];
        res.push(0xf7 + len_data.len() as u8);
        res.extend_from_slice(len_data);
    }
    res.extend_from_slice(data);
    res
}
