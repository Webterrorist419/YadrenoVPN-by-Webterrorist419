#!/usr/bin/env bash
# Native binary installer. Run with bash, as root on the target machine.
set -euo pipefail
umask 077
fail(){ printf 'Ошибка установки. %s\n' "$*" >&2; exit 1; }
[[ $(uname -s) == Linux && $(uname -m) == x86_64 ]] || fail "Требуется Linux x86-64"
[[ $EUID -eq 0 ]] || fail "Запустите через sudo bash"
[[ -d /run/systemd/system ]] || fail "Нужен systemd"
# BEGIN native HTTPS helpers
check_certificate(){
    local domain=$1 cert=$2 private=$3
    [[ -s $cert && -s $private ]] || return 1
    openssl x509 -in "$cert" -noout -checkend 0 >/dev/null || return 1
    openssl x509 -in "$cert" -noout -checkhost "$domain" | grep -Fq "does match certificate" || return 1
    local pub key
    pub=$(openssl x509 -in "$cert" -noout -pubkey) || return 1
    key=$(openssl pkey -in "$private" -passin pass: -pubout) || return 1
    [[ -n $pub && $pub == "$key" ]]
}
proxy_config(){
    local cert=${1:-} key=${2:-} fallback='return 404;'
    if [[ -n $cert ]]; then fallback="return 308 https://$source\$request_uri;"; fi
    cat <<CONF
$owner
server {
    listen 80;
    server_name $source;
    location ^~ /.well-known/acme-challenge/ { root $challenge; }
    location / { $fallback }
}
CONF
    [[ -n $cert ]] || return 0
    cat <<CONF
server {
    listen 443 ssl;
    server_name $source;
    ssl_certificate $cert;
    ssl_certificate_key $key;
    ssl_protocols TLSv1.2 TLSv1.3;
    client_max_body_size 16m;
    add_header X-Content-Type-Options nosniff always;
    location / {
        proxy_pass http://127.0.0.1:$port;
        proxy_http_version 1.1;
        proxy_set_header Host \$host;
        proxy_set_header X-Real-IP \$remote_addr;
        proxy_set_header X-Forwarded-Proto https;
        proxy_set_header X-Forwarded-For "";
        proxy_set_header Forwarded "";
        proxy_buffering off;
        proxy_read_timeout 90s;
    }
}
CONF
}
reload_proxy(){
    local report
    report=$(nginx -t 2>&1) || { printf '%s\n' "$report" >&2; return 1; }
    if [[ $report == *"conflicting server name"* ]]; then printf '%s\n' "$report" >&2; return 1; fi
    systemctl enable nginx && systemctl reload-or-restart nginx
}
tls_preflight(){
    local file
    for file in "$proxy" "$timer" "$renew"; do
        [[ ! -L $file ]] || fail "Ссылка вместо конфигурации HTTPS"
        if [[ -e $file ]]; then
            [[ -f $file && $(head -n1 "$file") == "$owner" ]] || fail "Настройка $file создана вручную"
        fi
    done
    [[ $tls_mode != external ]] || return 0
    local packages=(nginx openssl)
    case "$tls_mode" in
        pem) [[ -f $pem && -f $pkey ]] || fail "Нужны полная цепочка сертификата PEM и ключ" ;;
        acme)
            [[ $email =~ ^[a-zA-Z0-9._+-]+@[a-zA-Z0-9.-]+\.[a-zA-Z]{2,63}$ && $consent == --accept-tos ]] || fail "Для Let's Encrypt укажите email и --accept-tos"
            packages+=(lego) ;;
        *) fail "Выберите external, pem или acme" ;;
    esac
    local tool
    for tool in "${packages[@]}"; do
        if ! command -v "$tool" >/dev/null; then
            apt-get update
            DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends "${packages[@]}"
            break
        fi
    done
    if [[ $tls_mode == pem ]]; then
        check_certificate "$source" "$pem" "$pkey" || fail "Проверьте домен, срок и соответствие закрытого ключа сертификату"
        install -m600 -- "$pem" "$work/chain"
        install -m600 -- "$pkey" "$work/key"
    fi
    nginx -t
}
save_tls(){
    local file
    mkdir "$snapshot/https"
    for file in "$proxy" "$timer" "$renew"; do
        if [[ -f $file ]]; then cp -a -- "$file" "$snapshot/https/"; fi
    done
    if systemctl is-enabled --quiet "${timer##*/}" 2>/dev/null; then touch "$snapshot/https/enabled"; fi
}
restore_tls(){
    local saved=$1 file
    [[ -d $saved/https ]] || return 0
    for file in "$proxy" "$timer" "$renew"; do
        if [[ -L $file ]] || { [[ -e $file ]] && [[ $(head -n1 "$file") != "$owner" ]]; }; then fail "Конфигурация HTTPS была изменена"; fi
    done
    if [[ -f $timer ]]; then systemctl disable --now "${timer##*/}" || :; fi
    for file in "$proxy" "$timer" "$renew"; do
        if [[ -f $saved/https/${file##*/} ]]; then
            install -m644 -- "$saved/https/${file##*/}" "$file"
        elif [[ -f $file ]]; then
            rm -- "$file"
        fi
    done
    systemctl daemon-reload
    if [[ -f $saved/https/enabled ]]; then systemctl enable --now "${timer##*/}"; fi
    if command -v nginx >/dev/null && systemctl is-active --quiet nginx; then nginx -t && systemctl reload nginx; fi
}
apply_proxy(){
    local bundle cert key
    if [[ -f $timer ]]; then systemctl disable --now "${timer##*/}" || return 1; fi
    if [[ -f $renew ]]; then rm -f -- "$timer" "$renew" && systemctl daemon-reload || return 1; fi
    if [[ $tls_mode == external ]]; then
        if [[ -f $proxy ]]; then rm -- "$proxy" && reload_proxy || return 1; fi
        return 0
    fi
    [[ ! -L $challenge && ! -L $secure && ! -L /etc/yadrenovpn-tls ]] || return 1
    install -d -m755 /etc/nginx/conf.d "$challenge" || return 1
    install -d -m700 "$secure" || return 1
    if [[ $tls_mode == pem ]]; then
        bundle=$(mktemp -d "$secure/pem-XXXXXXXX") || return 1
        cert=$bundle/fullchain.pem
        key=$bundle/privkey.pem
        install -m600 "$work/chain" "$cert" && install -m600 "$work/key" "$key" || return 1
    else
        local client
        client=$(command -v lego) || return 1
        proxy_config > "$work/proxy" && install -m644 "$work/proxy" "$proxy" && reload_proxy || return 1
        cert=$secure/certificates/$source.crt
        key=$secure/certificates/$source.key
        local opts=(--accept-tos --email "$email" --domains "$source" --path "$secure" --http --http.webroot "$challenge")
        if [[ -s $cert && -s $key ]]; then
            "$client" "${opts[@]}" renew --days 30 || return 1
        else
            "$client" "${opts[@]}" run || return 1
        fi
        cat > "$work/renew" <<UNIT
$owner
[Unit]
Description=Renew YadrenoVPN certificate ($name)
After=network-online.target nginx.service
[Service]
Type=oneshot
UMask=0077
ExecStart=$client ${opts[*]} renew --days 30
ExecStartPost=/usr/sbin/nginx -t
ExecStartPost=/usr/bin/systemctl reload nginx
UNIT
        cat > "$work/timer" <<UNIT
$owner
[Unit]
Description=Renew YadrenoVPN certificate ($name)
[Timer]
OnCalendar=daily
RandomizedDelaySec=2h
Persistent=true
[Install]
WantedBy=timers.target
UNIT
        install -m644 "$work/renew" "$renew" && install -m644 "$work/timer" "$timer" || return 1
        systemctl daemon-reload && systemctl enable --now "${timer##*/}" || return 1
    fi
    check_certificate "$source" "$cert" "$key" || return 1
    proxy_config "$cert" "$key" > "$work/proxy" && install -m644 "$work/proxy" "$proxy" && reload_proxy || return 1
    curl -kfsS --noproxy '*' --resolve "$source:443:127.0.0.1" --retry 4 --retry-connrefused --max-time 6 "https://$source/health" | grep -q '"ready":true'
}
# END native HTTPS helpers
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
            7) read -rp 'Домен без https:// > ' host
               read -rp "1) Внешний HTTPS  2) Свои файлы PEM  3) Let's Encrypt > " action
               case $action in
                    1) bash "$0" web "$name" "$host" external || : ;;
                    2) read -rp 'Полная цепочка сертификата > ' source
                       read -rp 'Закрытый ключ > ' tmp
                       bash "$0" web "$name" "$host" pem "$source" "$tmp" || : ;;
                    3) read -rp 'Адрес электронной почты > ' source
                       read -rp "Для принятия условий Let's Encrypt (https://letsencrypt.org/repository/) введите ДА > " action
                       if [[ $action == ДА ]]; then bash "$0" web "$name" "$host" acme "$source" --accept-tos || :; fi ;;
               esac ;;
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
owner="# Managed by YadrenoVPN local manager: $name"
proxy=/etc/nginx/conf.d/yadrenovpn-$name.conf
renew=/etc/systemd/system/yadrenovpn-cert-$name.service
timer=/etc/systemd/system/yadrenovpn-cert-$name.timer
secure=/etc/yadrenovpn-tls/$name
challenge=/var/www/yadrenovpn-$name
tls_mode=external
if [[ $action == web ]]; then tls_mode=${4:-external}; fi
email=${5:-}
consent=${6:-}
pem=${5:-}
pkey=${6:-}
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
    restore_tls "$saved"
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
        tls_preflight
        "$work/yadrenovpn" web-config "$folder/rust-config.json" "$work/config.json" "$new_origin"
    fi
elif [[ -d $source ]]; then
    cp -- "$source/$archive" "$source/$archive.sha256" "$work/"
else
    [[ $source =~ ^rust-v[0-9]+\.[0-9]+\.[0-9]+([.-][A-Za-z0-9.-]+)?$ ]] || fail "Укажите тег rust-vX.Y.Z или каталог с готовой сборкой"
    url="https://github.com/Webterrorist419/YadrenoVPN-by-Webterrorist419/releases/download/$source"
    for filename in "$archive.sha256" "$archive"; do
        curl --fail --location --silent --show-error --proto '=https' --proto-redir '=https' --retry 3 --connect-timeout 15 --max-time 180 "$url/$filename" -o "$work/$filename"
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
    if [[ $action == web || $action == web-off ]]; then save_tls; fi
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
        if [[ $action == web || $action == web-off ]]; then
            apply_proxy || { printf 'Ошибка настройки HTTPS, восстанавливаю экземпляр\n' >&2; false; }
        fi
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
