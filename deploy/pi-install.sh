#!/bin/sh
# Rotstegen på Pi:n, en gång (efter deploy-pi.sh och när DNS för
# connections.levandevideo.se pekar på Pi:n):
#   sudo ~/fyrklang/pi-install.sh
set -eu
cd /home/brynte/fyrklang
cp fyrklang.service /etc/systemd/system/fyrklang.service
systemctl daemon-reload
systemctl enable --now fyrklang
cp nginx-connections.conf /etc/nginx/sites-available/connections
ln -sf /etc/nginx/sites-available/connections /etc/nginx/sites-enabled/connections
nginx -t
systemctl reload nginx
certbot --nginx -d connections.levandevideo.se --redirect
sleep 2
curl -fsS http://127.0.0.1:8100/health && echo " – Fyrklang är igång"
