#!/bin/bash

set -e # Exit immediately on any command failure

# 0) Initialization
TIMESTAMP=$(date +%Y%m%d_%H%M%S)
MASTER_FILE="perf_metrics_${TIMESTAMP}.csv"

# Initialize the aggregate CSV early so structure exists even on first-run failure.
echo "timestamp,party_id,n,t,phase,duration_ms,duration_min" > "$MASTER_FILE"

# Increase file descriptor limit for larger N (N=20+ needs many connections)
ulimit -n 4096 2>/dev/null || true

# Build release binary (debug is too slow for meaningful benchmarks)
echo "Building release version..."
if ! cargo build --release; then
    echo "Build failed! Please check your src/main.rs path and Cargo.toml"
    exit 1
fi

# =================================================================
# Core benchmark loop:
# Sequence of N values to test.
# The script runs 3, 5, 10, ... until resource limits are reached.
# Adjust this list as needed.
# =================================================================
INSTANCES=(3 5 10 20 30 50 75 100) 

for N in "${INSTANCES[@]}"
do
    # [Modified] T is minimum signer count.
    # Use N/2 + 1 so N=5 => T=3 (3-of-5 threshold).
    T=$((N/2 + 1))
    
    # Skip this (N, T) pair if it already exists in the aggregate file.
    # Regex "^[^,]*,$N,$T," matches CSV shape "...,n,t,..."
    if [ -f "$MASTER_FILE" ] && grep -q "^[^,]*,$N,$T," "$MASTER_FILE"; then
        echo "Skipping N=$N, T=$T (already exists in $MASTER_FILE)"
        continue
    fi

    echo "--------------------------------------------------"
    echo "Starting Benchmark: N=$N, T=$T"
    echo "--------------------------------------------------"

    # Pre-generate primes serially to avoid CPU saturation.
    echo "Pre-generating primes serially..."
    for (( i=0; i<$N; i++ ))
    do
        # Only generate if the expected cache file is missing.
        if [ ! -f "primes_p$i.json" ]; then
            ./target/release/party --party-id $i --n $N --t $T --run-id "init" --gen-primes-only
        fi
    done

    # Use readable timestamp as Run ID
    RUN_ID="bench-n${N}-${TIMESTAMP}"

    # 1) Start relay server in background
    # Ensure old server is dead (fixes "missing field id" error if old binary is running)
    # Use specific target path to avoid killing unrelated system processes.
    pkill -f "target/release/server" || true
    pkill -f "target/release/party" || true
    sleep 1
    ./target/release/server > "server_${RUN_ID}.log" 2>&1 &
    SERVER_PID=$!
    sleep 2 # Wait for server boot

    # Check if server is still running
    if ! kill -0 $SERVER_PID 2>/dev/null; then
        echo "Server failed to start! Check server_${RUN_ID}.log"
        cat "server_${RUN_ID}.log"
        exit 1
    fi

    # 2) Start N party processes concurrently
    PIDS=""
    for (( i=0; i<$N; i++ ))
    do
       # Start party with current N and T
       ./target/release/party --party-id $i --n $N --t $T --run-id $RUN_ID > "party_${RUN_ID}_p${i}.log" 2>&1 &
       
       # Track process IDs for wait()
       PIDS="$PIDS $!"
    done

    # 3) Wait for all parties in this round.
    # If any process fails, abort subsequent stress rounds.
    FAILED=0
    for PID in $PIDS; do
        wait $PID || FAILED=1
    done

    # 4) Merge per-party CSV data (attempt merge even on failure).
    for f in perf_metrics_${RUN_ID}_p*.csv; do
        if [ -f "$f" ]; then
            # Append rows and skip header
            tail -n +2 "$f" >> "$MASTER_FILE"
            # Remove temp file
            rm "$f"
        fi
    done

    if [ $FAILED -eq 1 ]; then
        echo "!!! Benchmark FAILED at N=$N, T=$T (System overloaded or Protocol Aborted)."
        echo "Check logs: party_${RUN_ID}_p*.log for detailed error messages."
        
        # Record a failure row for postmortem analysis.
        echo "$(date +'%Y-%m-%d %H:%M:%S'),FAIL,$N,$T,CRASH,0,0.0000" >> "$MASTER_FILE"
        
        kill $SERVER_PID 2>/dev/null || true
        pkill -f "target/release/party" || true
        echo "Final results saved to $MASTER_FILE"
        exit 1
    fi

    echo "Data for N=$N merged into $MASTER_FILE"

    # 5) Cleanup environment for next N.
    # Stop server and clear lingering processes.
    kill $SERVER_PID 2>/dev/null || true
    # Force kill any lingering parties to prevent interference
    pkill -f "target/release/party" || true
    
    echo "Completed N=$N"
    echo ""
    sleep 2 # Cooldown to release ports and CPU resources
done

echo "All benchmarks finished!"
echo "Data saved to '$MASTER_FILE'. You can analyze it now."
