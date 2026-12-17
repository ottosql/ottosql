#!/bin/sh
# A private network for testing SSH connections (tests/ssh_tunnel.rs): an SSH server,
# and a PostgreSQL and a MySQL that only that server can reach. Nothing else is touched.
#
#   scripts/ssh-test-env.sh up <folder>   makes keys in <folder> and starts it all
#   scripts/ssh-test-env.sh down          stops and removes it all
#
# Then: OTTOSQL_TEST_SSH=<folder> cargo test --test ssh_tunnel
#
# `task ssh-up`, `task ssh-down` and `task ssh-test` do all this, in target/ssh-test-keys.
set -eu

NET=ottosql-ssh
PORT=2222

down() {
    docker rm -f ottosql-ssh-server ottosql-ssh-pg ottosql-ssh-mysql >/dev/null 2>&1 || true
    docker network rm "$NET" >/dev/null 2>&1 || true
}

up() {
    mkdir -p "$1"
    # Without CDPATH, or a cd it finds the folder through prints the folder too.
    keys=$(CDPATH= cd -- "$1" && pwd)
    [ -f "$keys/plain" ] || ssh-keygen -q -t ed25519 -N '' -C plain -f "$keys/plain"
    [ -f "$keys/locked" ] || ssh-keygen -q -t ed25519 -N 'open-sesame' -C locked -f "$keys/locked"
    [ -f "$keys/rsa" ] || ssh-keygen -q -t rsa -b 3072 -N '' -C rsa -f "$keys/rsa"
    [ -f "$keys/stranger" ] || ssh-keygen -q -t ed25519 -N '' -C stranger -f "$keys/stranger"
    # The server's own key, kept here so it doesn't change each time this comes up.
    [ -f "$keys/host" ] || ssh-keygen -q -t ed25519 -N '' -C ottosql-ssh-test -f "$keys/host"
    cat "$keys/plain.pub" "$keys/locked.pub" "$keys/rsa.pub" >"$keys/authorized_keys"

    down
    docker network create "$NET" >/dev/null
    docker run -d --name ottosql-ssh-pg --network "$NET" -e POSTGRES_PASSWORD=dbsql-test \
        -e POSTGRES_DB=dbsql_test postgres:18 \
        -c ssl=on -c ssl_cert_file=/etc/ssl/certs/ssl-cert-snakeoil.pem \
        -c ssl_key_file=/etc/ssl/private/ssl-cert-snakeoil.key >/dev/null
    docker run -d --name ottosql-ssh-mysql --network "$NET" -e MYSQL_ROOT_PASSWORD=dbsql-test \
        -e MYSQL_DATABASE=dbsql_test mysql:8.4 >/dev/null
    docker run -d --name ottosql-ssh-server --network "$NET" -p "127.0.0.1:$PORT:22" \
        -v "$keys:/tmp/keys:ro" alpine:3.20 sh -c '
            apk add --quiet --no-progress openssh-server &&
            cp /tmp/keys/host /etc/ssh/ssh_host_ed25519_key &&
            cp /tmp/keys/host.pub /etc/ssh/ssh_host_ed25519_key.pub &&
            chmod 600 /etc/ssh/ssh_host_ed25519_key &&
            ssh-keygen -A &&
            adduser -D otto &&
            echo otto:otto-password | chpasswd &&
            mkdir -p /home/otto/.ssh &&
            cp /tmp/keys/authorized_keys /home/otto/.ssh/authorized_keys &&
            chown -R otto /home/otto/.ssh &&
            chmod 700 /home/otto/.ssh &&
            chmod 600 /home/otto/.ssh/authorized_keys &&
            exec /usr/sbin/sshd -D -e -o AllowTcpForwarding=yes -o PasswordAuthentication=yes
        ' >/dev/null

    # Ready when each answers, not just when each has started.
    tries=0
    until docker exec ottosql-ssh-server sh -c 'nc -z 127.0.0.1 22' >/dev/null 2>&1 &&
        docker exec ottosql-ssh-pg pg_isready -q -U postgres -d dbsql_test >/dev/null 2>&1 &&
        docker exec ottosql-ssh-mysql mysql -uroot -pdbsql-test -e 'SELECT 1' dbsql_test >/dev/null 2>&1; do
        tries=$((tries + 1))
        [ "$tries" -lt 120 ] || { echo "It didn't come up in time." >&2; exit 1; }
        sleep 1
    done
    cat <<READY
Ready. To try it in the connection form:
  Host ottosql-ssh-pg, port 5432, user postgres, password dbsql-test, database dbsql_test
  (or ottosql-ssh-mysql, port 3306, user root, the same password and database)
  Connect over SSH: host 127.0.0.1, port 2222, user otto
  Identity file $keys/plain, or none and the password otto-password
For the tests: OTTOSQL_TEST_SSH=$keys
READY
}

case "${1:-}" in
    up) up "${2:?which folder for the keys?}" ;;
    down) down ;;
    *) echo "usage: $0 up <folder> | down" >&2; exit 2 ;;
esac
