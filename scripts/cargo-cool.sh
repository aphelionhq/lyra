#!/bin/sh
# Keep the Mac cool: efficiency cores only, two jobs.
exec taskpolicy -b env CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}" cargo "$@"
