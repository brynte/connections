# Fyrklang

Ett ordspel: sexton ord, fyra grupper om fyra. Hitta grupperna innan du gjort fyra misstag.
Gåtorna läggs in för hand på `/admin`.

- Spelet: `/` visar den senaste gåtan med dagens datum eller tidigare; `/?p=<id>` en viss gåta.
  Alla publicerade gåtor listas under spelet.
- Admin: `/admin`, lösenordet är `ADMIN_PASSWORD`. En gåta utan datum är ett utkast och syns bara
  för admin (förhandsgranska via länken i editorn). En gåta med framtida datum publiceras den dagen.
- Varje gåta har fyra misstag, eller (kryssruta i editorn) obegränsat antal försök, med eller utan en Ge upp-knapp som visar svaren.
- När spelet är slut visas grupperna i svårighetsordning, eller (val per gåta) som spelaren hittade dem eller i en egen ordning.
- Gissningar sparas anonymt (slumpat spelar-id per webbläsare) i `guesses.jsonl` bredvid gåtfilen. I admin visar
  "Gissningar" per gåta statistik, vanligaste felgissningar och varje spelares gissningar, live via SSE.
  Inloggad admins egna spel räknas inte.
- Gåtorna sparas i `DATA_FILE` (JSON, standard `data/puzzles.json`). Rätta svar skickas inte till
  webbläsaren förrän spelet är slut; gissningar kontrolleras av servern.

## Köra lokalt

```bash
ADMIN_PASSWORD=något-långt INSECURE_COOKIE=1 cargo run   # http://127.0.0.1:8100
```

Miljövariabler: `ADMIN_PASSWORD` (krävs, minst 8 tecken), `BIND_ADDR` (127.0.0.1:8100),
`DATA_FILE`, `INSECURE_COOKIE=1` (inloggningskakan utan Secure, för http lokalt), `RUST_LOG`.

## Raspberry Pi (connections.levandevideo.se)

```bash
deploy/deploy-pi.sh        # korskompilerar, laddar upp till ~/fyrklang och startar om
```

Första gången skapar skriptet `~/fyrklang/.env` på Pi:n med ett slumpat adminlösenord. Sedan, en gång:
DNS-posten `connections` → Pi:ns adress och `sudo ~/fyrklang/pi-install.sh` på Pi:n (systemd, nginx,
certbot). Lösenordet: `ssh pi.levandevideo.se grep ADMIN_PASSWORD fyrklang/.env`.
Säkerhetskopia av gåtorna: `~/fyrklang/data/puzzles.json`.
