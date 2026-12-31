#!/bin/bash
# sudo ./install.sh [launchd-oomd options]   install and start (log-only unless --kill is given)
# sudo ./install.sh start|stop|restart|remove    It never starts at boot; after a crash launchd restarts it.
# Programs to leave alone are listed in /etc/launchd-oomd.omit, which is read once at every start.
set -euo pipefail
L=local.launchd-oomd; BIN=/usr/local/libexec/launchd-oomd; PL=/Library/LaunchDaemons/$L.plist; LOG=/var/log/launchd-oomd.log; OMIT=/etc/launchd-oomd.omit
plist() { # BINARY LOG [options]
  local b=$1 l=$2 a; shift 2
  esc() { sed 's/&/\&amp;/g;s/</\&lt;/g;s/>/\&gt;/g' <<<"$1"; }
  echo '<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>'
  echo "<key>Label</key><string>$L</string><key>ProgramArguments</key><array><string>$(esc "$b")</string><string>--log</string><string>$(esc "$l")</string>"
  for a in "$@"; do echo "<string>$(esc "$a")</string>"; done
  echo '</array><key>RunAtLoad</key><false/><key>KeepAlive</key><dict><key>Crashed</key><true/><key>AfterInitialDemand</key><true/></dict>'
  echo "<key>ProcessType</key><string>Interactive</string><key>StandardErrorPath</key><string>$l</string></dict></plist>"
}
if [[ ${1:-} == print-plist ]]; then shift; plist "$@"; exit; fi
[[ $EUID == 0 ]] || { echo "run with sudo"; exit 1; }
stop() { launchctl bootout system/$L 2>/dev/null || true; for _ in {1..50}; do launchctl print system/$L >/dev/null 2>&1 || return 0; sleep .2; done
  echo "launchd-oomd is still loaded, try again"; return 1; }
start() { launchctl print system/$L >/dev/null 2>&1 || launchctl bootstrap system $PL; launchctl kickstart system/$L; report; }
report() { # how the running process started and what was wrong with the omit file; fails if nothing runs
  local pid
  for _ in {1..60}; do # launchd may wait 10 s before it starts a crashed service again
    sleep .2; pid=$(launchctl print system/$L 2>/dev/null | awk '/^\tpid =/ {print $3}') || true
    [[ -n $pid ]] && awk -v start=" started pid=$pid " '/ warning: / {w = w $0 "\n"; next}
      index($0, start) {s = w $0} {w = ""} END {if (s == "") exit 1; print s}' $LOG 2>/dev/null && return
  done
  [[ -z $pid ]] || { echo "running as pid $pid, its start is no longer in $LOG"; return; }
  echo "launchd-oomd does not run. The end of $LOG:"; tail -n 5 $LOG; return 1
}
omit_file() { # never overwritten: once created it belongs to the user
  [[ ! -e $OMIT ]] || return 0
  cat > $OMIT <<'END'
# launchd-oomd never kills the programs listed here. What they start can still be killed on its own.
# One regular expression per line, searched in the full path of the program. Lines starting with # do not count.
# The file is read once at start. After a change: sudo ./install.sh restart
#
# Examples:
# /OrbStack\.app/
# /Runner\.(Listener|Worker)$
END
  chown root:wheel $OMIT; chmod 644 $OMIT
}
case ${1:-} in
  start) start;; stop) stop; echo stopped;; restart) stop; start;;
  remove) stop; rm -f $PL $BIN; echo "removed (kept: $LOG $OMIT)";;
  *) cd "$(dirname "$0")"; NEW=target/release/launchd-oomd
     [[ -x $NEW ]] || { echo "build it first, without sudo: cargo build --release"; exit 1; }
     # The same options as for the service. Nothing is created before they are known to be right.
     $NEW --status --omit-file "$(ls $OMIT 2>/dev/null || echo /dev/null)" "$@"; stop
     install -d -o root -g wheel -m 755 /usr/local/libexec; install -o root -g wheel -m 755 $NEW $BIN
     omit_file; plist $BIN $LOG --omit-file $OMIT "$@" > $PL; chown root:wheel $PL; chmod 644 $PL; plutil -lint -s $PL; start;;
esac
