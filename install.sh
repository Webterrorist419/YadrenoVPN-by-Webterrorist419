#!/usr/bin/env bash
# Native binary installer. Run with bash, as root on the target machine.
set -euo pipefail
umask 077
fail(){ printf 'Ошибка установки. %s\n' "$*" >&2; exit 1; }
[[ $(uname -s) == Linux && $(uname -m) == x86_64 ]] || fail "Требуется Linux x86-64"
[[ $EUID -eq 0 ]] || fail "Запустите через sudo bash"
[[ -d /run/systemd/system ]] || fail "Нужен systemd"
action=${1:-}
name=${2:-}
source=${3:-}
config=${4:-}
[[ $name =~ ^[a-z][a-z0-9_-]{0,20}$ ]] || fail "Укажите имя экземпляра"
root=/opt/yadrenovpn
folder=$root/$name
account=yadreno-$name
unit=yadrenovpn-$name.service
service=/etc/systemd/system/$unit
archive=yadrenovpn-x86_64-unknown-linux-musl.tar.gz
previous=$folder/rust-backups
for file in "$root" "$folder" "$service" "$folder/app" "$folder/app/config.py" "$folder/data" "$folder/rust-config.json" "$previous"; do
    [[ ! -L $file ]] || fail "Символическая ссылка в пути установки"
done
exists=0
[[ ! -d $folder ]] || exists=1
case "$action" in
    install) [[ $exists == 0 && ! -e $service && -f $config ]] || fail "install NAME VERSION CONFIG.json требует новый экземпляр и конфигурацию" ;;
    upgrade|rollback) [[ -f $service && -d $folder/data && -f $folder/data/vpn_bot.db ]] || fail "Не найдена старая установка"
        grep -Fxq "User=$account" "$service" || fail "Неизвестный владелец службы"
        grep -Fq "$folder/" "$service" || fail "Путь экземпляра не соответствует службе" ;;
    *) fail "install NAME VERSION CONFIG.json | upgrade NAME VERSION | rollback NAME" ;;
esac
if ! command -v curl >/dev/null || ! command -v tar >/dev/null || [[ ! -s /etc/ssl/certs/ca-certificates.crt ]]; then
    apt-get update
    DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends curl ca-certificates tar gzip
fi
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
restore(){
    local saved=$1
    [[ -s $saved/service && -s $saved/data/vpn_bot.db ]] || fail "Резервная копия неполна"
    systemctl stop "$unit"
    # Preserve the state being rolled back, including journal and WAL.
    local archived
    archived=$(mktemp -d "$previous/before-rollback-XXXXXXXX")
    for item in data web_runtime rust-config.json yadrenovpn; do
        if [[ -e $folder/$item ]]; then mv -- "$folder/$item" "$archived/"; fi
        if [[ -e $saved/$item ]]; then cp -a -- "$saved/$item" "$folder/"; fi
    done
    cp -a -- "$service" "$archived/service"
    install -m644 "$saved/service" "$service"
    systemctl daemon-reload
    systemctl reset-failed "$unit" || true
    if [[ -e $saved/enabled ]]; then systemctl enable "$unit"; else systemctl disable "$unit"; fi
    if [[ -e $saved/running ]]; then
        systemctl start "$unit"
        sleep 2
        systemctl is-active --quiet "$unit" || fail "Не удалось запустить прежнюю службу"
    fi
    printf 'Восстановлено из %s\n' "$saved"
}
if [[ $action == rollback ]]; then
    read -r nonce < "$previous/LAST"
    [[ $nonce =~ ^snapshot-[A-Za-z0-9]+$ ]] || fail "Неверная резервная копия"
    restore "$previous/$nonce"
    exit 0
fi
if [[ -d $source ]]; then
    cp -- "$source/$archive" "$source/$archive.sha256" "$work/"
else
    [[ $source =~ ^rust-v[0-9]+\.[0-9]+\.[0-9]+([.-][A-Za-z0-9.-]+)?$ ]] || fail "Укажите тег rust-vX.Y.Z или каталог с готовой сборкой"
    url="https://github.com/Webterrorist419/YadrenoVPN-by-Webterrorist419/releases/download/$source"
    for filename in "$archive.sha256" "$archive"; do
        curl --fail --location --silent --show-error --proto '=https' --proto-redir '=https' --retry 3 "$url/$filename" -o "$work/$filename"
    done
fi
(
    cd "$work"
    read -r hash filename < "$archive.sha256"
    [[ $hash =~ ^[[:xdigit:]]{64}$ && $filename == "$archive" ]] || fail "Неверный формат SHA-256"
    printf '%s  %s\n' "$hash" "$archive" | sha256sum -c -
    tar -xzf "$archive" --no-same-owner --no-same-permissions yadrenovpn
    [[ -f yadrenovpn && ! -L yadrenovpn ]]
    chmod 755 yadrenovpn
    ./yadrenovpn --version
)
if [[ $action == install ]]; then
    install -d -m755 "$root"
    if id "$account" >/dev/null 2>&1; then fail "Системный пользователь уже существует"; fi
    useradd --system --user-group --home-dir "$folder" --no-create-home --shell /usr/sbin/nologin "$account"
    install -d -m750 -o root -g "$account" "$folder"
    install -d -m700 -o "$account" -g "$account" "$folder/data" "$folder/web_runtime"
    install -m640 -o root -g "$account" "$config" "$folder/rust-config.json"
else
    install -d -m700 "$previous"
    snapshot=$(mktemp -d "$previous/snapshot-XXXXXXXX")
    cp -a "$service" "$snapshot/service"
    systemctl is-active --quiet "$unit" && touch "$snapshot/running"
    systemctl is-enabled --quiet "$unit" && touch "$snapshot/enabled"
    if [[ ! -f $folder/rust-config.json ]]; then
        [[ -s $folder/app/config.py ]] || fail "Нет config.py"
        "$work/yadrenovpn" import-config "$folder/app/config.py" "$work/config.json"
        cp -a "$folder/app/config.py" "$snapshot/config.py"
    fi
    systemctl stop "$unit"
    trap 'if [[ -e $snapshot/running ]]; then systemctl start "$unit"; fi' ERR
    for item in data web_runtime rust-config.json yadrenovpn; do
        if [[ -e $folder/$item ]]; then cp -a -- "$folder/$item" "$snapshot/"; fi
    done
    [[ -s $snapshot/data/vpn_bot.db ]]
    printf '%s\n' "$(basename "$snapshot")" > "$previous/LAST"
    trap 'trap - ERR; restore "$snapshot"; exit 1' ERR
    if [[ -f $work/config.json ]]; then
        install -m640 -o root -g "$account" "$work/config.json" "$folder/rust-config.json"
        if [[ -d $folder/app/web_runtime && ! -e $folder/web_runtime ]]; then cp -a "$folder/app/web_runtime" "$folder/web_runtime"; fi
    fi
    install -d -m700 -o "$account" -g "$account" "$folder/web_runtime"
fi
install -m755 "$work/yadrenovpn" "$folder/yadrenovpn.new"
mv -f -- "$folder/yadrenovpn.new" "$folder/yadrenovpn"
cd "$folder"
check=$(runuser -u "$account" -- ./yadrenovpn --check)
port=${check##*port=}
[[ $port =~ ^[0-9]+$ ]]
cat > "$service" <<UNIT
[Unit]
Description=YadrenoVPN Rust ($name)
After=network-online.target
Wants=network-online.target
[Service]
Type=simple
User=$account
Group=$account
WorkingDirectory=$folder
ExecStart=$folder/yadrenovpn
Restart=on-failure
RestartSec=5
TimeoutStopSec=45
UMask=0077
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=$folder/data $folder/web_runtime
[Install]
WantedBy=multi-user.target
UNIT
chmod 644 "$service"
systemctl daemon-reload
systemctl enable --now "$unit"
for _ in {1..60}; do
    if systemctl is-active --quiet "$unit" && curl -fs --max-time 1 "http://127.0.0.1:$port/health" | grep -q '"ready":true'; then
        sleep 1
        systemctl is-active --quiet "$unit"
        trap - ERR
        printf 'Служба %s запущена. Порт %s\n' "$unit" "$port"
        exit 0
    fi
    sleep 1
done
printf 'Проверка работоспособности не прошла\n' >&2
false
