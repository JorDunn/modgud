#!/bin/sh
# Every stand-in of tests/niri_config.rs is a symlink to this file, and reads
# what it does from the `.body` file beside the link. A test must not write a
# program and then run it: a child that another test thread forks at that
# moment still holds the file open for writing, and the run fails with "Text
# file busy".
. "$0.body"
