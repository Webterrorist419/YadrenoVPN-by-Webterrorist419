#!/usr/bin/env bash
# Isolated TLS check. No service changes, ACME requests or public listeners.
set -euo pipefail
work=$(mktemp -d)
pid=
cleanup(){
    if [[ -n $pid ]]; then kill -QUIT "$pid" 2>/dev/null || :; wait "$pid" || :; fi
    rm -rf -- "$work"
}
trap cleanup EXIT
# shellcheck disable=SC1090
source <(sed -n '/^# BEGIN native HTTPS helpers/,/^# END native HTTPS helpers/p' install.sh)
export source=test.invalid challenge=$work/acme port=34268 owner='# YadrenoVPN test'
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=test.invalid -addext "subjectAltName=DNS:test.invalid" -keyout "$work/key" -out "$work/cert" 2>/dev/null
openssl genrsa -out "$work/other" 2048 2>/dev/null
check_certificate "$source" "$work/cert" "$work/key"
if check_certificate wrong.invalid "$work/cert" "$work/key" || check_certificate "$source" "$work/cert" "$work/other"; then exit 1; fi
cat > "$work/nginx.conf" <<NGINX
pid $work/nginx.pid;
error_log $work/error.log;
daemon off;
events {}
http {
    access_log off;
    server {
        listen 127.0.0.1:$port;
        location /health { return 200 "\$http_host / \$http_x_forwarded_proto / \$http_x_forwarded_for"; }
    }
    include $work/vhost.conf;
}
NGINX
for phase in acme pem; do
    if [[ $phase == acme ]]; then proxy_config; else proxy_config "$work/cert" "$work/key"; fi |
        sed -e 's/listen 80;/listen 127.0.0.1:34269;/' -e 's/listen 443 ssl;/listen 127.0.0.1:34270 ssl;/' > "$work/vhost.conf"
    nginx -t -c "$work/nginx.conf" -p "$work"
done
nginx -c "$work/nginx.conf" -p "$work" &
pid=$!
curl --retry 4 --retry-connrefused --retry-delay 1 --max-time 5 --resolve test.invalid:34270:127.0.0.1 --noproxy '*' -fs --cacert "$work/cert" -H 'X-Forwarded-For: 192.0.2.1' https://test.invalid:34270/health | grep -Fxq 'test.invalid / https / '
echo 'TLS, hostname, private key, ACME config and proxy checks passed'
