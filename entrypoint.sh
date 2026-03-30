#!/bin/bash
set -e

# Use the first argument as runtime mode
MODE=$1

# Show help when no mode is provided
if [ -z "$MODE" ]; then
    echo "Error: No mode specified."
    echo "Usage: docker run <image> [server|party] [args...]"
    exit 1
fi

# Shift mode arg and pass remaining args to target binary
shift

case "$MODE" in
  "server")
    echo "=== Starting Relay Server Mode ==="
    # Start server and forward optional extra arguments
    exec server "$@"
    ;;
  "party")
    echo "=== Starting Party Node Mode ==="
    # Start party and forward remaining args (e.g., --party-id 0 --n 3 ...)
    exec party "$@"
    ;;
  *)
    echo "Error: Unknown mode '$MODE'"
    echo "Available modes: server, party"
    exit 1
    ;;
esac
