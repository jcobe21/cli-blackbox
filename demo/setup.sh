#!/bin/bash
# Runs hidden inside the VHS container: a plain user, a fake Node API project, tools on PATH.
set -e
rm -f /tmp/.demo-db-up
useradd -m -s /bin/bash user
install -m755 /vhs/bbx /vhs/glow /vhs/fakebin/* /usr/local/bin/
cat >> /home/user/.bashrc <<'RC'
PS1='\[\e[1;32m\]user@dev\[\e[0m\]:\[\e[1;34m\]\w\[\e[0m\]\$ '
export GLAMOUR_STYLE=dark LANG=C.UTF-8 LC_ALL=C.UTF-8 LESSCHARSET=utf-8
RC
mkdir -p /home/user/shop-api/src/api /home/user/shop-api/src/cart
cd /home/user/shop-api
printf '{ "name": "shop-api", "version": "2.4.0", "scripts": { "test": "jest" } }\n' > package.json
printf 'services:\n  db:\n    image: postgres:17\n' > compose.yaml
chown -R user:user /home/user
mkdir -p /vhs/out && chmod 777 /vhs/out
