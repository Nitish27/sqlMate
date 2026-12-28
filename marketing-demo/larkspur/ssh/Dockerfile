# Disposable SSH server for the SSH host-key screenshot. Password sign-in only, for the user "tunnel".
# It listens on 127.0.0.1 only (see compose.yml). Never expose it.
FROM alpine:3.22
RUN apk add --no-cache openssh-server \
 && adduser -D -s /bin/false tunnel && echo "tunnel:larkspur-demo-only" | chpasswd \
 && printf '%s\n' 'AllowTcpForwarding yes' 'PasswordAuthentication yes' 'PermitRootLogin no' 'X11Forwarding no' \
    > /etc/ssh/sshd_config.d/larkspur.conf
# A new host key on every start, so sqlMate shows its "new server" prompt each time.
CMD ["sh", "-c", "ssh-keygen -A && exec /usr/sbin/sshd -D -e"]
