#!/bin/bash

# Clean old processes
pkill -f "target/.*/party"
pkill -f "target/.*/server"

# Build (use release for realistic performance)
echo "Building..."
cargo build --release

# Config
N=5   # Total parties: 5
T=3   
RUN_ID="manual-run-$(date +%Y%m%d_%H%M%S)"

# Pre-generate primes serially to avoid CPU contention
echo "Checking/Generating primes..."
for (( i=0; i<$N; i++ ))
do
   if [ ! -f "primes_p$i.json" ]; then
       echo "Generating primes for party $i (this may take a while)..."
       ./target/release/party --party-id $i --n $N --t $T --run-id $RUN_ID --gen-primes-only
   fi
done

# Start server
./target/release/server &
SERVER_PID=$!
echo "Server running (PID: $SERVER_PID)"
sleep 1

echo "Starting $N parties..."
PIDS=""
for (( i=0; i<$N; i++ ))
do
   ./target/release/party --party-id $i --n $N --t $T --run-id $RUN_ID &
   PIDS="$PIDS $!"
done

# Wait for all child processes
for PID in $PIDS; do
    wait $PID
done

# Stop server after completion
kill $SERVER_PID

echo "Run finished. Metrics saved to perf_metrics_${RUN_ID}_p*.csv"