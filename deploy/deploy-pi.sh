#!/bin/sh
# Bygg här, lägg binären på Pi:n i ~/fyrklang och starta om.
# Första gången: kör också  sudo ~/fyrklang/pi-install.sh  på Pi:n.
set -eu
cd "$(dirname "$0")/.."
PI="${PI:-pi.levandevideo.se}"
deploy/build-pi.sh
ssh "$PI" 'mkdir -p ~/fyrklang/bin ~/fyrklang/data'
scp -q deploy/pi/fyrklang "$PI:fyrklang/bin/fyrklang.new"
scp -q deploy/fyrklang.service deploy/nginx-connections.conf deploy/pi-install.sh "$PI:fyrklang/"
ssh "$PI" 'set -eu
  cd ~/fyrklang
  chmod +x pi-install.sh
  # Adminlösenordet skapas en gång och ligger bara i .env på Pi:n.
  if [ ! -f .env ]; then
    umask 077
    printf "BIND_ADDR=127.0.0.1:8100\nDATA_FILE=/home/brynte/fyrklang/data/puzzles.json\nADMIN_PASSWORD=%s\n" \
      "$(head -c 18 /dev/urandom | base64 | tr -d "/+=")" > .env
    echo "Skapade ~/fyrklang/.env med ett nytt adminlösenord."
  fi
  mv bin/fyrklang.new bin/fyrklang
  chmod +x bin/fyrklang
  if systemctl is-enabled fyrklang >/dev/null 2>&1; then
    pid=$(systemctl show -p MainPID --value fyrklang)
    [ "$pid" = 0 ] || kill "$pid"
    sleep 2
    for i in $(seq 15); do
      curl -fsS -m 2 127.0.0.1:8100/health 2>/dev/null && { echo; exit 0; }
      sleep 2
    done
    echo "fyrklang kom inte upp:" >&2
    journalctl -u fyrklang -n 10 --no-pager -q >&2
    exit 1
  else
    echo "Tjänsten finns inte än: kör  sudo ~/fyrklang/pi-install.sh  på Pi:n."
  fi'
