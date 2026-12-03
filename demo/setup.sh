#!/bin/bash
# Runs hidden inside the VHS container: a plain user, a fake firmware repo, tools on PATH.
set -e
useradd -m -s /bin/bash user
install -m755 /vhs/bbx /vhs/glow /vhs/fakebin/* /usr/local/bin/
cat >> /home/user/.bashrc <<'RC'
PS1='\[\e[1;32m\]user@lab\[\e[0m\]:\[\e[1;34m\]\w\[\e[0m\]\$ '
export GLAMOUR_STYLE=dark LANG=C.UTF-8 LC_ALL=C.UTF-8 LESSCHARSET=utf-8
RC
mkdir -p /home/user/fw/blinky/src /home/user/fw/blinky/build
cd /home/user/fw/blinky
printf 'int main(void) { for (;;) {} }\n' > src/main.c
printf 'void gpio_init(void) {}\n' > src/gpio.c
chown -R user:user /home/user
