#!/bin/sh
# One-time setup of a relay host, run as a sudoer with deploy/ copied over:
#   sh setup.sh <public-ip>
# Installs Docker, the compose file, the environment and the deploy command.
# The CI deploy key goes in ~/.ssh/authorized_keys as
#   command="/usr/local/sbin/outis-deploy",restrict ssh-ed25519 …
set -eu
ip=${1:?usage: setup.sh <public-ip>}
here=$(dirname "$0")

sudo apt-get update -qq
sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq docker.io docker-compose-v2
sudo systemctl enable --now docker

id outis >/dev/null 2>&1 || sudo useradd --system --home /var/lib/outis --shell /usr/sbin/nologin outis
sudo install -d -o outis -g outis -m 700 /var/lib/outis
sudo install -d -m 755 /opt/outis
sudo install -m 644 "$here/compose.yaml" /opt/outis/compose.yaml
sudo install -m 755 "$here/outis-deploy" /usr/local/sbin/outis-deploy
[ -f /opt/outis/.env ] || sudo tee /opt/outis/.env >/dev/null <<ENV
OUTIS_TAG=none
OUTIS_UID=$(id -u outis)
OUTIS_GID=$(id -g outis)
PUBLIC_IP=$ip
OUTIS_CHAIN_RPC=https://rpc.testnet.soniclabs.com
OUTIS_CONTRACT=0xDef8fcc55e816997aDF30a0c2521C2E5876Ad342
# 0.001 S a message
OUTIS_PRICE=1000000000000000
ENV
sudo chmod 600 /opt/outis/.env
echo "ready: open TCP 4101-4102 and UDP 4101, 4103 to the world, then deploy"
