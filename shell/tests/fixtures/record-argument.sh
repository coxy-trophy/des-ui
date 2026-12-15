#!/bin/sh
test "$#" = 1 || exit 2
printf "%s" "$1" > "$0.args"
