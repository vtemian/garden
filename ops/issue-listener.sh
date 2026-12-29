#!/bin/bash
# Issue the private listener's first end-entity certificate on the control host.
set -euo pipefail
umask 077
cd "${1:?Supply the instance edge directory}"
[[ -f config.json && -f server.pem && -f server.key ]]
for file in listener.pem listener.key; do [[ ! -e $file && ! -L $file ]]; done
address=$(jq -er .address config.json)
[[ $address =~ ^(100|127)(\.[0-9]{1,3}){3}$ ]]
work=$(mktemp -d .issue.XXXXXXXX)
trap 'rm -rf -- "$work"' EXIT
openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
    -subj /CN=Garden -keyout "$work/key" -out "$work/request"
openssl x509 -req -in "$work/request" -CA server.pem -CAkey server.key \
    -set_serial "0x$(openssl rand -hex 16)" -days 180 -out "$work/cert" \
    -extfile <(printf '%s\n' "subjectAltName=IP:$address" 'basicConstraints=critical,CA:FALSE' \
        'keyUsage=critical,digitalSignature' 'extendedKeyUsage=serverAuth')
openssl verify -purpose sslserver -verify_ip "$address" -CAfile server.pem "$work/cert"
ln "$work/key" listener.key
ln "$work/cert" listener.pem
