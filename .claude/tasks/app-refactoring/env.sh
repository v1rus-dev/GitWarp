# Sourced by the mission runner for every session and check.
# /tmp is a tmpfs shared with other projects; when it is full, linking the ui doctests fails
# with "No space left on device". Keep temporary files on disk instead.
mission_tmp=/var/tmp/gitwarp-mission
mkdir -p -m 700 "$mission_tmp" && [ -O "$mission_tmp" ] && export TMPDIR="$mission_tmp" CLAUDE_CODE_TMPDIR="$mission_tmp"
unset mission_tmp
