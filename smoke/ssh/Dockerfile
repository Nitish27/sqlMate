# Disposable SSH server for the tunnel tests. It accepts any public key, so never expose it.
FROM alpine:3.22
RUN apk add --no-cache openssh-server \
 && for user in tunnel dropped; do \
      adduser -D -s /bin/false $user && echo "$user:sqlmate-smoke-only" | chpasswd || exit 1; done \
 && printf '#!/bin/sh\necho "$1 $2"\n' > /usr/local/bin/any-key && chmod 755 /usr/local/bin/any-key \
 && printf '%s\n' \
    'AllowTcpForwarding yes' 'PasswordAuthentication yes' 'PermitRootLogin no' \
    'PerSourcePenalties no' 'MaxStartups 100' \
    'AuthorizedKeysCommand /usr/local/bin/any-key %t %k' 'AuthorizedKeysCommandUser nobody' \
    > /etc/ssh/sshd_config.d/smoke.conf
CMD ["sh", "-c", "ssh-keygen -A && exec /usr/sbin/sshd -D -e"]
