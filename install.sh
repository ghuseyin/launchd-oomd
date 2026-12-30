#!/bin/bash
# sudo ./install.sh [launchd-oomd options]   install and start (log-only unless --kill is given)
# sudo ./install.sh start|stop|remove    It never starts at boot; after a crash launchd restarts it.
set -euo pipefail
L=local.launchd-oomd; BIN=/usr/local/libexec/launchd-oomd; PL=/Library/LaunchDaemons/$L.plist; LOG=/var/log/launchd-oomd.log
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
stop() { launchctl bootout system/$L 2>/dev/null || true; for _ in {1..20}; do launchctl print system/$L >/dev/null 2>&1 || return 0; sleep .2; done; }
start() { launchctl print system/$L >/dev/null 2>&1 || launchctl bootstrap system $PL; launchctl kickstart system/$L; sleep 2; tail -n 3 $LOG; }
case ${1:-} in
  start) start;; stop) stop; echo stopped;; remove) stop; rm -f $PL $BIN; echo "removed (log kept: $LOG)";;
  *) cd "$(dirname "$0")"; NEW=target/release/launchd-oomd
     [[ -x $NEW ]] || { echo "build it first, without sudo: cargo build --release"; exit 1; }
     $NEW "$@" --status; stop
     install -d -o root -g wheel -m 755 /usr/local/libexec; install -o root -g wheel -m 755 $NEW $BIN
     plist $BIN $LOG "$@" > $PL; chown root:wheel $PL; chmod 644 $PL; plutil -lint -s $PL; start;;
esac
