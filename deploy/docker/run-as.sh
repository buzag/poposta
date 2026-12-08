#!/bin/sh
# run-as <user> <command> [args…]: runs a command as another user, the way
# gosu did (replaced, so the image carries no extra Go binary for scanners
# to flag). exec keeps the process id, so the entrypoint can signal it.
set -eu
user=$1; shift
HOME=$(getent passwd "$user" | cut -d: -f6)
export HOME
exec setpriv --reuid="$user" --regid="$user" --init-groups -- "$@"
