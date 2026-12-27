# rexcode-network

Remote chat creation, sending and replay between Linux machines over mutual
TLS 1.3. The host proxies authorized requests to its local `rexcoded`.

There is no listener unless you run `serve` with an address, and no discovery.

## Set up

Create a certificate on **each** machine. Private keys never leave it. The
host's certificate must name the address clients connect to (OpenSSL 3):

```sh
umask 077
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
  -days 365 -subj /CN=rexcode \
  -addext 'subjectAltName=IP:100.101.102.103' \
  -addext 'basicConstraints=critical,CA:FALSE' \
  -keyout key.pem -out cert.pem
```

A client certificate needs the same options; its `subjectAltName` is not
checked. `CA:FALSE` is required: CA certificates are rejected.

Copy each `cert.pem` to the other machine over a channel you trust, and compare
`openssl x509 -noout -fingerprint -sha256 -in cert.pem` on both ends. This
comparison is what confirms the device's identity.

On the host, with `rexcoded` running:

```sh
rexcode-network grant --peer laptop --cert laptop.pem --project alpha
rexcode-network serve --listen 100.101.102.103:7443 --cert cert.pem --key key.pem
```

On the client:

```sh
rexcode-network remote --connect 100.101.102.103:7443 --server-cert host.pem \
  --cert cert.pem --key key.pem --project alpha -- create "Remote chat"
```

Replace `create …` with `send CONVERSATION TEXT` or
`replay CONVERSATION [AFTER]`. To retry a command safely, pass the printed ID
back with `--command-id`.

## Addresses

`--listen` takes one specific IP: a LAN address (RFC 1918, IPv4 link-local or
IPv6 unique local), a tailnet address (100.64.0.0/10 or Tailscale's IPv6) or
loopback. Wildcard and public addresses are refused. To select a LAN interface,
give its address. Linux may accept packets for that address on another
interface, so use a firewall if the interface boundary matters. An address
range does not prove that a network is trustworthy; authentication does not
depend on it.

## Grants and projects

A project is a name on the host that groups conversations for access. A
conversation is visible remotely only if a peer of that project created it, or
you assigned it:

```sh
rexcode-network assign --conversation ID --project alpha
rexcode-network unassign --conversation ID
rexcode-network revoke --peer laptop --project alpha
```

Each connection is bound to one project. A running host rereads the grants file
(by default `$XDG_STATE_HOME/rexcode/network-grants.json`), so changes need no
restart. Revocation closes matching connections within about 200 ms. An
unreadable or damaged file denies everyone. Removing a peer's last grant also
removes its certificate. Tailnet membership alone grants nothing.

## Limits

- **A grant lets the peer prompt the agent on the host**, with whatever access
  that provider has there. A project does not confine files or tools.
- Revocation ends access. It does not stop a turn already running, or undo a
  command already given to the daemon.
- There is no remote interrupt, approval, attachment, offline queue or live
  event push yet. Poll with `replay`.
- At most 32 connections at once; idle ones close after five minutes.
- Certificates expire and are replaced by revoking and granting again.
