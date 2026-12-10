#!/bin/bash
# Live test of the installed "Harper Fork": types into a throwaway TextEdit window, waits for the
# correction card, presses Tab and prints the text before and after.
#
#   ./live-test.sh "hey, qq about fintech. where is the key?" WAIT TAB
#   ./live-test.sh "hey, qq about fintech." WAIT TAB " where is the key?" WAIT TAB WAIT
#
# Each argument is a text to type, WAIT (8 s, then print the text), a number of seconds to wait,
# or TAB. The app that runs this
# needs Accessibility (System Settings > Privacy & Security). Keep the test window in front.
set -u
before=$(pgrep -x TextEdit | sort)
# A second TextEdit, with macOS's own corrections off for it alone: they would fix the text first.
open -n -a TextEdit --args -NSAutomaticCapitalizationEnabled NO -NSAutomaticSpellingCorrectionEnabled NO \
	-NSAutomaticPeriodSubstitutionEnabled NO -NSAutomaticTextCompletionEnabled NO \
	-NSAutomaticQuoteSubstitutionEnabled NO -NSAutomaticDashSubstitutionEnabled NO \
	-NSShowAppCentricOpenPanelInsteadOfUntitledFile NO -ApplePersistenceIgnoreState YES
sleep 3
pid=$(comm -13 <(echo "$before") <(pgrep -x TextEdit | sort) | head -1)
[ -z "$pid" ] && { echo "the test TextEdit did not start"; exit 1; }
trap 'kill "$pid"' EXIT

process="(first process whose unix id is $pid)"
front() {
	osascript -e "tell application \"System Events\" to set frontmost of $process to true" >/dev/null
	sleep 0.7
}
read_text() {
	osascript -e "tell application \"System Events\" to get value of text area 1 of scroll area 1 of window 1 of $process" 2>&1
}
# Sends keys only while the test window is in front, so they never land in another app.
keys() {
	osascript -e "tell application \"System Events\"
		if unix id of (first process whose frontmost is true) is not $pid then error \"the test window is not in front\"
		$1
	end tell" 2>&1
}

front
for step in "$@"; do
	case "$step" in
	TAB)
		keys 'key code 48'
		sleep 2.5
		echo "after Tab: [$(read_text)]"
		;;
	WAIT)
		sleep 8
		echo "now:       [$(read_text)]"
		;;
	[0-9]*) sleep "$step" ;;
	*)
		front
		# shortcut: the text goes into AppleScript as is, so it cannot hold a double quote or backslash.
		keys "keystroke \"$step\""
		;;
	esac
done
