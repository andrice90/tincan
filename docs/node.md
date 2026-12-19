# Hosting nodes

A hosting node is a headless Tin Can peer (`tincan-node`) that you run on an always-on machine: a home server, a NAS, a VPS, usually in Docker. A server's owner adds the node to the server. While the node is online it hosts that server, so history, joins, voice and files keep working when every member's PC is off. While it is offline, the members host among themselves exactly as before, and the node takes hosting back when it returns.

One node can host up to 20 servers (`TINCAN_MAX_SERVERS`), and a server can list up to 4 nodes.

## Quick start (Docker)

From the repository root:

```sh
docker compose up -d
docker compose exec tincan-node tincan-node pairing-code
```

The second command prints a code starting with `tincan1n`. In Tin Can, as the server's owner, paste the code in **Hosting node pairing code** when you create the server, or later open the server menu (or **Add node** in the **Nodes** card under the member list), choose **Hosting nodes**, paste the code and choose **Add node**. Within about 20 seconds the node shows as online in the **Nodes** card and becomes the host (the server header says "Hosted by Hosting node"). If someone is in a voice room right then, the handoff waits until the room is empty.

Every member needs a build that knows hosting nodes before the owner adds one: older builds reject the new event (see "Compatibility" below).

Without Docker, build and run the binary directly:

```sh
cargo build --release -p tincan-node
./target/release/tincan-node run --data ./tincan-node-data
./target/release/tincan-node pairing-code --data ./tincan-node-data
```

## Settings

Set them as environment variables (Docker) or flags.

| Variable | Flag | Default | What it does |
| --- | --- | --- | --- |
| `TINCAN_DATA` | `--data` | `./tincan-node-data` (`/data` in the image) | Data folder: identity key, pairing token, database, kept files. |
| `TINCAN_NODE_NAME` | `--name` | `Hosting node` | Name shown in member lists. |
| `TINCAN_PORT` | `--port` | `11204` | UDP port the node listens on. |
| `TINCAN_PUBLIC_ADDR` | `--public-addr` | none | Public `host[:port]` list (comma separated) put first in the pairing code. Set it when you forward the port. |
| `TINCAN_RELAY` | `--relay` | `default` | `default` (n0's public relays, as in the app), `disabled` (direct and LAN only), or a list of relay URLs, such as your own `iroh-relay`. |
| `TINCAN_MDNS` | `--mdns` | `true` | LAN discovery. |
| `TINCAN_MAX_SERVERS` | `--max-servers` | `20` | Most servers this node joins. Pairing beyond it is refused. |
| `TINCAN_KEEP_FILES` | `--keep-files` | `true` | Keep copies of attachments, avatars and server icons (see "Files"). |
| `TINCAN_LOG` | | `info` | Log filter (`tracing` syntax). |

## Networking

The node works behind NAT without any setup: members reach it by hole punching or, failing that, through the relays. For the best voice quality forward the UDP port (11204 by default) to the node and set `TINCAN_PUBLIC_ADDR` to your public IP or DNS name. A node that is reached only through a relay carries every member's voice and video through that relay, and n0's public relays are rate-limited.

The node ranks first for hosting whenever it is online and a member, whether or not it has a direct path. A node that only works through a relay still hosts. If that is too slow for voice, fix the port forward or remove the node.

## Commands

| Command | What it does |
| --- | --- |
| `tincan-node run` | Start the node (the default). It prints the pairing code at start. |
| `tincan-node pairing-code` | Print the current pairing code (from `pairing-code.txt` in the data folder). |
| `tincan-node rotate-token` | Make a new pairing token. Old codes stop working; restart the node after. Servers already using the node keep it. |
| `tincan-node health` | Exit 0 if the running node wrote its status in the last 2 minutes. Used by the image's `HEALTHCHECK`. |

The data folder also holds `status.json`: the servers the node is in, whether it is hosting each one, and how many members are online. It is rewritten every 30 seconds.

`docker compose stop` (SIGTERM) hands hosting to the best member that is online before the node exits; the compose file gives it 20 seconds.

## Removing a node

In **Hosting nodes**, choose **Remove**, or click the node in the **Nodes** card and choose **Remove node**. The node loses its hosting priority at once and is removed from the server, and the members' usual election decides the next host. Stopping the container alone does not remove it from the server: members just host while it is away.

## Files

With `TINCAN_KEEP_FILES=true` the node downloads every attachment, avatar and server icon that the servers it hosts refer to, and serves them to members. A file then stays downloadable after its uploader goes offline. The node follows the app's rule for who may fetch a blob: it serves a blob to a server only if it fetched it from a member of that server, so a member of one server can't use the node to read another server's files. Files over the app's 25 MB limit are not kept.

## Security

- **The pairing code is a capability.** It holds the node's address and a random 128-bit token. Anyone with the code can attach the node to a server they own, until the node is full (`TINCAN_MAX_SERVERS`). Treat it like a password: don't post it, and run `rotate-token` if it leaks. Wrong tokens are rate limited (a burst of 10, then one per 5 seconds) and compared in constant time.
- **The code is printed in the container log at start.** Anyone who can read the node's logs can read it.
- **The node is a member.** Pairing makes the owner's app create a one-use invite and send it to the node, which joins like anyone else. The node holds the server secret, stores the full history, and, as host, forwards voice and video in plaintext like any member host does (media is not end-to-end encrypted in this version). Run it only on a machine you trust as much as a member's PC.
- **Only the owner lists nodes.** `HostingNodes` is an owner-signed event, validated by every member like any other owner-only event. A member cannot make itself a node or hand hosting to one. A listed node gets hosting priority only while it is a member: removing it from the server drops the priority even if the list still names it.
- **A node is no new trust root.** It can't forge or alter events, and the merge and takeover rules are unchanged (see architecture.md, "Security model"). What it can do as host is what any host can do: censor, reorder fan-out, and see media.

## Compatibility

`HostingNodes` is a new event (body index 14). Builds before it reject the event in validation, so a member on an older build stops accepting the owner's events after a node is added. Update every member first. The node and the app must come from the same release.

## Troubleshooting

- **"Couldn't reach the node. Check that it is running and that its port is open."** Check that the node is running (`docker compose ps`), that the code is the current one, and that UDP 11204 is open or the relays are on. Without a port forward, the first contact can take a few seconds while hole punching runs.
- **"Wrong pairing code. Copy it again from the node's log."** The token was rotated, or the code was copied from another node. Run `pairing-code` again.
- **"This node already hosts 20 servers, its limit."** Raise `TINCAN_MAX_SERVERS` and restart, or run a second node.
- **"The node couldn't reach anyone in the server in time."** The node got the invite but couldn't connect to the server's host within 60 seconds. Check the node's outbound network and relay setting, then try again.
- **The node is listed but a member is still host.** The handoff waits until no voice room is in use. It also needs the node online and connected to the current host. The host's app log (`logs\tincan.log` in its profile folder) says "a hosting node is online: handing hosting to it" when the handoff starts; the node's log shows connection errors if it can't reach the host.
