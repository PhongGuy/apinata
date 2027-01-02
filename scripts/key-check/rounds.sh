#!/usr/bin/env bash
# Runs inside the container of scripts/key-check.sh: starts one X server, opens the window in it and
# counts, per part, what the app did with real key presses. Exits 1 when a part that must be clean
# is not, 2 when the server or the window never came up.
set -uo pipefail

server=$1
for part in $PARTS; do
  case $part in
    held | together | map | repeat | typing | stall) ;;
    *) echo "key-check: unknown part '$part'" >&2; exit 2 ;;
  esac
done
work=$(mktemp -d)
out=$work/out log=$work/app.log
export XDG_RUNTIME_DIR=$work/run HOME=$work/home DISPLAY=:7
mkdir -m 700 "$XDG_RUNTIME_DIR" "$HOME"
# Software rendering only, the same on every machine.
drivers=(/usr/share/vulkan/icd.d/lvp_icd*.json)
export VK_DRIVER_FILES=${drivers[0]}

give_up() {
  echo "$server: $1" >&2
  tail -n 20 "$work"/*.log "$out" >&2
  exit 2
}

# Waits up to 20 s for a command to succeed.
until_true() {
  for _ in $(seq 400); do "$@" >/dev/null 2>&1 && return 0; sleep 0.05; done
  return 1
}

case $server in
  xvfb) Xvfb $DISPLAY -screen 0 1280x800x24 -nolisten tcp >"$work/server.log" 2>&1 & ;;
  xorg) Xorg $DISPLAY -config /check/driver/dummy.conf -noreset -nolisten tcp -novtswitch \
    -logfile "$work/xorg.log" >"$work/server.log" 2>&1 & ;;
  xwayland)
    weston --backend=headless --width=1400 --height=900 --socket=key-check >"$work/weston.log" 2>&1 &
    until_true test -S "$XDG_RUNTIME_DIR/key-check" || give_up "the compositor did not start"
    WAYLAND_DISPLAY=key-check Xwayland $DISPLAY -geometry 1280x800 -nolisten tcp \
      >"$work/server.log" 2>&1 & ;;
esac
until_true xdpyinfo || give_up "the X server did not start"

mkfifo "$work/in"
KEY_CHECK_LOG=$log /check/key_check <"$work/in" >"$out" 2>"$work/app-stderr.log" &
exec 3>"$work/in"

count() { grep -c "^$1" "$out"; }
more_than() { (($(count "$1") > $2)); }
# Sends a command and waits for the line that answers it.
tell() {
  local before
  before=$(count "$2")
  echo "$1" >&3
  until_true more_than "$2" "$before" || give_up "no answer to '$1'"
}
press() { xdotool "$@" || give_up "xdotool $*"; }
tap() { press key --delay 30 "$1"; }

until_true grep -q '^open' "$out" || give_up "the window did not open"
window=$(xdotool search --sync --onlyvisible --pid $! 2>/dev/null | tail -n 1)
[[ -n $window ]] || window=$(xdotool search --onlyvisible --name '.*' | tail -n 1)
press windowfocus --sync "$window"
# A first press shows that keys arrive at all; the rounds would pass on a deaf window.
tell reset ready
tap Return
until_true more_than asked 0 || give_up "the window gets no keys"
# And a key that came only once while held would never answer anything.
tell reset ready
downs=$(count "down enter")
press keydown Return
sleep 2
press keyup Return
until_true more_than "down enter" $((downs + 10)) || give_up "a held key does not repeat"
tell reset ready

failed=0
report() { echo "$server  $1"; }

# Enter opens a question and stays down for two seconds: it must not answer it, and the next Enter must.
held() {
  local round before wrong=0 lost=0
  for round in $(seq "$HELD"); do
    tell reset ready
    before=$(count answered)
    press keydown Return
    sleep 2
    press keyup Return
    sleep 0.15
    if more_than answered "$before"; then wrong=$((wrong + 1)); continue; fi
    tap Return
    sleep 0.15
    more_than answered "$before" || lost=$((lost + 1))
  done
  report "held: $wrong of $HELD questions answered by the held key, $lost fresh presses lost"
  ((wrong + lost == 0)) || failed=1
}

# Ctrl+Enter opens a question and both keys come up at once: the next Enter must answer it.
together() {
  local round before lost=0
  for round in $(seq "$TOGETHER"); do
    tell reset ready
    before=$(count answered)
    press keydown Control_L keydown Return
    sleep 0.15
    press keyup --delay 0 Return keyup --delay 0 Control_L
    sleep 0.15
    tap Return
    sleep 0.15
    more_than answered "$before" || lost=$((lost + 1))
  done
  report "together: $lost of $TOGETHER fresh presses lost"
  ((lost == 0)) || failed=1
}

# The keyboard layout changes while Enter is down.
map() {
  local before layout now wrong=0 lost=0
  for layout in dk us dk us; do
    tell reset ready
    before=$(count answered)
    press keydown Return
    sleep 1
    setxkbmap "$layout" 2>/dev/null
    now=$(setxkbmap -query 2>/dev/null | awk '/^layout:/ { print $2 }')
    [[ $now == "$layout" ]] || give_up "the layout did not change"
    sleep 1
    press keyup Return
    sleep 0.15
    if more_than answered "$before"; then wrong=$((wrong + 1)); continue; fi
    tap Return
    sleep 0.15
    more_than answered "$before" || lost=$((lost + 1))
  done
  report "map: $wrong of 4 questions answered by the held key, $lost fresh presses lost"
  ((wrong + lost == 0)) || failed=1
}

# How often a key held for three seconds counts, to compare with the same run on another build.
repeat() {
  local key name before
  for key in a Right; do
    tell text typing
    name=${key,,}
    before=$(count "down $name")
    press keydown "$key"
    sleep 3
    press keyup "$key"
    sleep 0.15
    report "repeat: $key held 3 s came $(($(count "down $name") - before)) times"
  done
}

# Two letters that overlap, let go in either order, and a shortcut let go Ctrl first.
typing() {
  local round before want='' got lost=0
  tell text typing
  for round in $(seq 20); do
    press keydown --delay 0 a keydown --delay 0 b keyup --delay 0 a keyup --delay 0 b
    press keydown --delay 0 c keydown --delay 0 d keyup --delay 0 d keyup --delay 0 c
    want+=abcd
  done
  sleep 0.3
  tell show text
  got=$(grep '^text' "$out" | tail -n 1)
  for round in $(seq 10); do
    tell reset ready
    before=$(count answered)
    press keydown Control_L keydown Return
    sleep 0.15
    press keyup --delay 0 Control_L keyup --delay 0 Return
    sleep 0.15
    tap Return
    sleep 0.15
    more_than answered "$before" || lost=$((lost + 1))
  done
  if [[ $got == "text $want" ]]; then got=right; else failed=1; fi
  report "typing: 80 overlapping letters came out ${got#text }, $lost of 10 presses lost after Ctrl first"
  ((lost == 0)) || failed=1
}

# Enter closes an alert and stays down, first as it is and then while the app stops for three
# seconds. Reported, not judged.
stall() {
  local stop round before wrong
  for stop in 0 3000; do
    wrong=0
    for round in $(seq 5); do
      tell reset ready
      tell alert alerted
      sleep 0.5
      before=$(count asked)
      press keydown Return
      sleep 0.3
      tell "stall $stop" stalled
      sleep 1
      press keyup Return
      sleep 0.15
      ! more_than asked "$before" || wrong=$((wrong + 1))
    done
    report "stall: with the app stopped for $stop ms the held key acted in $wrong of 5 rounds (not judged)"
  done
}

read -r load _ </proc/loadavg
report "start, load $load"
for part in $PARTS; do "$part"; done
read -r load _ </proc/loadavg
report "end, load $load"
if [[ -s $log ]]; then sed "s/^/$server  log: /" "$log"; fi
exit "$failed"
