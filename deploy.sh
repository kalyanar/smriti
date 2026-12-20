#!/bin/sh
# One command: your own Smriti on your own Cloudflare account. See hosts/cloudflare/deploy.sh --help.
exec "$(dirname "$0")/hosts/cloudflare/deploy.sh" "$@"
