#!/usr/bin/env bash
# Kept so `./dev.sh [REPO]` still works. `./dev` is the entry point now, and it
# covers every client rather than only the window:
#
#   ./dev.sh      [REPO]      this, spelled out: the desktop window
#   ./dev tui     diff .      the terminal
#   ./dev web     diff .      the loopback agent API
#   ./dev                     the rest
exec "$(dirname "$0")/dev" app "$@"
