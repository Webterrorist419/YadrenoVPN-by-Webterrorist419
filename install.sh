#!/usr/bin/env bash
# Native binary installer. Run with bash, as root on the target machine.
set -euo pipefail
umask 077
fail(){ printf 'Ошибка установки. %s\n' "$*" >&2; exit 1; }
[[ $(uname -s) == Linux && $(uname -m) == x86_64 ]] || fail "Требуется Linux x86-64"
[[ $EUID -eq 0 ]] || fail "Запустите через sudo bash"
[[ -d /run/systemd/system ]] || fail "Нужен systemd"
list_instances() {
    local name service
    for service in /etc/systemd/system/yadrenovpn-*.service; do
        [[ -f $service && ! -L $service ]] || continue
        name=${service##*/yadrenovpn-}
        name=${name%.service}
        printf '%-24s ' "$name"
        systemctl is-active "yadrenovpn-$name.service" || :
    done
}
menu() {
    local choice action name source tmp lang admins token port host
    while true; do
        printf '\nYadrenoVPN · Русское меню\n1) Установить экземпляр  2) Список и статус  3) Запустить  4) Остановить\n5) Перезапустить  6) Журнал  7) Домен сайта и Mini App  8) Отключить сайт\n9) Обновить  10) Откат  11) Восстановить базу  0) Выход\n'
        read -rp 'Действие > ' choice || return 0
        case $choice in
            0) return 0 ;;
            2) list_instances; continue ;;
            1|3|4|5|6|7|8|9|10|11) ;;
            *) continue ;;
        esac
        read -rp 'Имя экземпляра > ' name
        [[ $name =~ ^[a-z][a-z0-9_-]{0,20}$ ]] || { printf 'Неверное имя\n'; continue; }
        case $choice in
            1)
                read -rp 'Тег rust-v… или каталог с архивом > ' source
                read -rp 'Язык (ar de en es fa fr id ja pt ru sk tr vi zh-CN zh-TW) [ru] > ' lang
                read -rp 'Telegram ID администраторов через запятую > ' admins
                read -rp 'Порт [авто] > ' port
                read -rsp 'Токен Telegram > ' token; printf '\n'
                lang=${lang:-ru}
                admins=${admins// /}
                if [[ ! $lang =~ ^[A-Za-z-]+$ || ! $admins =~ ^[1-9][0-9]*(,[1-9][0-9]*)*$ || ! $token =~ ^[0-9]+:[A-Za-z0-9_-]+$ || ! ${port:-null} =~ ^([0-9]+|null)$ ]]; then
                    unset token; printf 'Неверные параметры\n'; continue
                fi
                tmp=$(mktemp)
                trap 'rm -f -- "$tmp"' EXIT
                printf '{"bot_token":"%s","admin_ids":[%s],"language":"%s","database":"data/vpn_bot.db","telegram_api":["https://api.telegram.org"],"telegram_oauth":["https://oauth.telegram.org"],"web_port":%s}\n' "$token" "$admins" "$lang" "${port:-null}" > "$tmp"
                unset token
                bash "$0" install "$name" "$source" "$tmp" || :
                rm -f -- "$tmp"; trap - EXIT ;;
            3|4|5|6)
                case $choice in 3) action=start;; 4) action=stop;; 5) action=restart;; 6) action=logs;; esac
                bash "$0" "$action" "$name" || : ;;
            7) read -rp 'Домен с внешним HTTPS-прокси > ' host
               bash "$0" web "$name" "$host" || : ;;
            8) bash "$0" web-off "$name" || : ;;
            9) read -rp 'Тег rust-v… или каталог с архивом > ' source
               bash "$0" upgrade "$name" "$source" || : ;;
            10) read -rp 'Для отката данных повторите имя > ' action
                if [[ $action == "$name" ]]; then bash "$0" rollback "$name" || :; fi ;;
            11) read -rp 'Путь к сохранённой базе SQLite > ' source
                read -rp 'Для замены базы повторите имя > ' action
                if [[ $action == "$name" ]]; then bash "$0" restore-db "$name" "$source" || :; fi ;;
        esac
    done
}
if [[ $# == 0 || $1 == menu ]]; then menu; exit 0; fi
if [[ $1 == list ]]; then list_instances; exit 0; fi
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
for file in "$root" "$folder" "$service" "$folder/app" "$folder/app/config.py" "$folder/app/web_runtime" "$folder/data" "$folder/data/vpn_bot.db" "$folder/instance.json" "$folder/web_runtime" "$folder/rust-config.json" "$folder/yadrenovpn" "$folder/yadrenovpn.new" "$previous" "$previous/LAST"; do
    [[ ! -L $file ]] || fail "Символическая ссылка в пути установки"
done
exists=0
[[ ! -d $folder ]] || exists=1
case "$action" in
    install) [[ $exists == 0 && ! -e $service && -f $config ]] || fail "install NAME VERSION CONFIG.json требует новый экземпляр и конфигурацию" ;;
    start|stop|restart|status|logs)
        [[ -f $service && -d $folder ]] || fail "Нет экземпляра"
        if [[ $action == logs ]]; then exec journalctl -u "$unit" --no-pager -n 100; fi
        exec systemctl "$action" "$unit" ;;
    upgrade|rollback|restore-db|web|web-off) [[ -f $service && -d $folder/data && -f $folder/data/vpn_bot.db ]] || fail "Не найдена старая установка"
        grep -Fxq "User=$account" "$service" || fail "Неизвестный владелец службы"
        grep -Fq "$folder/" "$service" || fail "Путь экземпляра не соответствует службе" ;;
    *) fail "install NAME VERSION CONFIG.json | upgrade NAME VERSION | rollback NAME" ;;
esac
if ! command -v curl >/dev/null || ! command -v tar >/dev/null || ! command -v gzip >/dev/null || ! command -v runuser >/dev/null || ! command -v flock >/dev/null || ! command -v useradd >/dev/null || [[ ! -s /etc/ssl/certs/ca-certificates.crt ]]; then
    apt-get update
    DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends curl ca-certificates tar gzip util-linux passwd
fi
exec 9>/run/yadrenovpn-install.lock
flock -n 9 || fail "Уже запущен установщик"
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
if [[ $action == web || $action == web-off || $action == restore-db ]]; then
    [[ -x $folder/yadrenovpn && -s $folder/rust-config.json ]] || fail "Требуется установленная версия на Rust"
    cp -- "$folder/yadrenovpn" "$work/"
    if [[ $action == restore-db ]]; then
        [[ -s $source && -f $source && ! -L $source && ! -s $source-wal && ! -s $source-journal ]] || fail "Нужна отдельная копия базы SQLite без незавершённых транзакций"
        head -c 16 "$source" | grep -aq 'SQLite format 3' || fail "Ожидается файл SQLite"
        cp -- "$source" "$work/db"
    else
        if [[ $action == web ]]; then
            [[ $source =~ ^[a-z0-9][a-z0-9.-]*[.][a-z]{2,63}$ && $source != *..* ]] || fail "Укажите домен HTTPS"
            new_origin="https://$source"
        else
            new_origin=off
        fi
        "$work/yadrenovpn" web-config "$folder/rust-config.json" "$work/config.json" "$new_origin"
    fi
elif [[ -d $source ]]; then
    cp -- "$source/$archive" "$source/$archive.sha256" "$work/"
else
    [[ $source =~ ^rust-v[0-9]+\.[0-9]+\.[0-9]+([.-][A-Za-z0-9.-]+)?$ ]] || fail "Укажите тег rust-vX.Y.Z или каталог с готовой сборкой"
    url="https://github.com/Webterrorist419/YadrenoVPN-by-Webterrorist419/releases/download/$source"
    for filename in "$archive.sha256" "$archive"; do
        curl --fail --location --silent --show-error --proto '=https' --proto-redir '=https' --retry 3 "$url/$filename" -o "$work/$filename"
    done
fi
if [[ $action == install || $action == upgrade ]]; then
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
fi
preserve_failed_install(){
    trap - ERR
    local saved
    if [[ -f $service ]]; then
        systemctl disable --now "$unit" || :
    fi
    saved=$(mktemp -d "$root/.failed-$name-XXXXXXXX")
    if [[ -f $service ]]; then mv -- "$service" "$saved/service"; systemctl daemon-reload; fi
    if [[ -d $folder ]]; then mv -- "$folder" "$saved/"; fi
    userdel "$account" || :
    printf 'Запуск прерван. Сохранены данные %s\n' "$saved" >&2
    exit 1
}
if [[ $action == install ]]; then
    [[ -d $root ]] || install -d -m711 "$root"
    "$work/yadrenovpn" prepare-install "$config" "$work/config.json" "$root"
    if id "$account" >/dev/null 2>&1; then fail "Системный пользователь уже существует"; fi
    useradd --system --user-group --home-dir "$folder" --no-create-home --shell /usr/sbin/nologin "$account"
    trap preserve_failed_install ERR
    install -d -m750 -o root -g "$account" "$folder"
    install -d -m700 -o "$account" -g "$account" "$folder/data" "$folder/web_runtime"
    install -m640 -o root -g "$account" "$work/config.json" "$folder/rust-config.json"
else
    install -d -m700 "$previous"
    snapshot=$(mktemp -d "$previous/snapshot-XXXXXXXX")
    cp -a "$service" "$snapshot/service"
    if [[ -f $folder/instance.json ]]; then cp -a "$folder/instance.json" "$snapshot/instance.json"; fi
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
    if [[ $action == restore-db ]]; then
        for tail in '' -wal -shm -journal; do
            if [[ -e $folder/data/vpn_bot.db$tail ]]; then mv -- "$folder/data/vpn_bot.db$tail" "$snapshot/pre-restore$tail"; fi
        done
        install -m600 -o "$account" -g "$account" "$work/db" "$folder/data/vpn_bot.db"
    fi
fi
install -m755 "$work/yadrenovpn" "$folder/yadrenovpn.new"
mv -f -- "$folder/yadrenovpn.new" "$folder/yadrenovpn"
cd "$folder"
mode=--check-installed
if [[ $action == install || $action == web || $action == web-off ]]; then mode=--apply-web; fi
check=$(runuser -u "$account" -- ./yadrenovpn "$mode")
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
    pid=$(systemctl show -p MainPID --value "$unit")
    if [[ $pid =~ ^[1-9][0-9]*$ && $(readlink "/proc/$pid/exe" || :) == "$folder/yadrenovpn" ]] &&
        systemctl is-active --quiet "$unit" && curl --noproxy '*' -fs --max-time 1 "http://127.0.0.1:$port/health" | grep -q '"ready":true'; then
        sleep 1
        [[ $(systemctl show -p MainPID --value "$unit") == "$pid" ]] || continue
        systemctl is-active --quiet "$unit"
        trap - ERR
        if [[ $mode == --apply-web ]]; then
            runuser -u "$account" -- ./yadrenovpn --publish-menu || printf 'Проверьте кнопку меню Telegram. Попытку можно повторить командой --publish-menu\n' >&2
        fi
        printf 'Служба %s запущена. Порт %s\n' "$unit" "$port"
        exit 0
    fi
    if [[ $(systemctl show -p NRestarts --value "$unit") -ge 2 ]]; then break; fi
    sleep 1
done
printf 'Проверка работоспособности не прошла\n' >&2
false
