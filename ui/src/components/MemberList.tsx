// Right panel: who is in the server, online first; hosting nodes in their own card under it. The shell's right slot sets the width
// and holds the grab bar.

import { ChevronUp, MessageSquare, Phone, Plus, Server, Trash2, UserMinus } from "lucide-react";
import { memo, useId, useMemo, useState } from "react";
import type { Member, ServerId } from "../api/types";
import { kickMember, messageUser, openDialog, removeHostingNode, startCall } from "../store/actions";
import { useStore } from "../store/store";
import { ICON_SM, PersonName, SpeakingAvatar } from "./common";
import { Menu, useMenu, type MenuItem } from "./Menu";
import { PersonVolumes } from "./VolumeSliders";

const EMPTY: Member[] = [];

const MemberRow = memo(function MemberRow({
  m,
  isMe,
  canCall,
  serverId,
  canRemove,
}: {
  m: Member;
  isMe: boolean;
  canCall: boolean;
  serverId: ServerId;
  canRemove: boolean;
}) {
  const menu = useMenu();
  const items: MenuItem[] = [
    { label: "Message", icon: <MessageSquare size={ICON_SM} />, onSelect: () => messageUser(m.userId) },
    { label: "Call", icon: <Phone size={ICON_SM} />, onSelect: () => startCall(m.userId), disabled: !m.online || !canCall },
  ];
  if (canRemove && !m.isOwner) {
    items.push("separator");
    items.push({
      label: "Remove from server",
      icon: <UserMinus size={ICON_SM} />,
      danger: true,
      onSelect: () => openDialog({ kind: "kick-member", serverId, userId: m.userId, name: m.name }),
    });
  }
  const content = (
    <>
      <SpeakingAvatar userId={m.userId} name={m.name} size={32} />
      <span className="member-name" title={m.name}>
        <PersonName userId={m.userId} name={m.name} you={isMe} />
      </span>
      {(m.isHost || m.isOwner) && (
        <span className="member-tags">
          {m.isHost && <span className="member-tag">Host</span>}
          {m.isOwner && <span className="member-tag">Owner</span>}
        </span>
      )}
    </>
  );
  return (
    <li>
      {isMe ? (
        <div className="member-row">{content}</div>
      ) : (
        <button
          type="button"
          className="member-row"
          aria-haspopup="menu"
          onClick={(e) => menu.openBelow(e.currentTarget, "end")}
          onContextMenu={menu.openAt}
        >
          {content}
        </button>
      )}
      {menu.anchor && (
        <Menu
          anchor={menu.anchor}
          items={items}
          onClose={menu.close}
          label={`${m.name} menu`}
          header={
            <>
              <span className="menu-head-name truncate">
                <PersonName userId={m.userId} name={m.name} />
              </span>
              {!isMe && <PersonVolumes userId={m.userId} />}
            </>
          }
        />
      )}
    </li>
  );
});

/** A hosting node: a server icon in place of the avatar, and its status. Only the owner gets a menu. */
const NodeRow = memo(function NodeRow({ m, serverId, canRemove }: { m: Member; serverId: ServerId; canRemove: boolean }) {
  const menu = useMenu();
  const status = m.online ? "Online" : "Offline";
  const remove = () =>
    void removeHostingNode(serverId, m.userId)
      .then(() => kickMember(serverId, m.userId))
      .catch(() => openDialog({ kind: "hosting-nodes", serverId }));
  const content = (
    <>
      <span className="node-icon" aria-hidden="true">
        <Server size={16} />
      </span>
      <span className="node-row-name" title={m.name}>
        <bdi>{m.name}</bdi>
      </span>
      <span className="member-tags">
        <span className="member-tag">{status}</span>
      </span>
    </>
  );
  return (
    <li className={m.online ? undefined : "is-offline"}>
      {canRemove ? (
        <button
          type="button"
          className="member-row"
          aria-haspopup="menu"
          onClick={(e) => menu.openBelow(e.currentTarget, "end")}
          onContextMenu={menu.openAt}
        >
          {content}
        </button>
      ) : (
        <div className="member-row">{content}</div>
      )}
      {menu.anchor && (
        <Menu
          anchor={menu.anchor}
          items={[{ label: "Remove node", icon: <Trash2 size={ICON_SM} />, danger: true, onSelect: remove }]}
          onClose={menu.close}
          label={`${m.name} menu`}
        />
      )}
    </li>
  );
});

/** The server's hosting nodes: a card under the member list, level with the composer.
 *  Collapsed until opened; it opens upward so the header stays in line. */
export function NodesCard({ serverId }: { serverId: ServerId }) {
  const members = useStore((s) => s.members[serverId] ?? EMPTY);
  const isOwner = useStore((s) => s.servers.find((x) => x.id === serverId)?.isOwner ?? false);
  const nodes = useMemo(() => members.filter((m) => m.isNode).sort((a, b) => a.name.localeCompare(b.name)), [members]);
  const [open, setOpen] = useState(false);
  const listId = useId();
  if (nodes.length === 0 && !isOwner) return null;
  const online = nodes.filter((m) => m.online).length;
  return (
    <section className="right-foot nodes-card" aria-label="Nodes">
      {open && (
        <div id={listId} className="nodes-card-body">
          {nodes.length > 0 ? (
            <ul>
              {nodes.map((m) => (
                <NodeRow key={m.userId} m={m} serverId={serverId} canRemove={isOwner} />
              ))}
            </ul>
          ) : (
            <p className="nodes-card-empty muted">No nodes yet.</p>
          )}
          {isOwner && (
            <button type="button" className="member-row nodes-card-add" onClick={() => openDialog({ kind: "hosting-nodes", serverId })}>
              <span className="node-icon" aria-hidden="true">
                <Plus size={16} />
              </span>
              Add node
            </button>
          )}
        </div>
      )}
      <button type="button" className="nodes-card-head" aria-expanded={open} aria-controls={listId} onClick={() => setOpen(!open)}>
        <Server size={ICON_SM} aria-hidden="true" />
        <span className="nodes-card-title">Nodes</span>
        <span className="faint">
          {online}/{nodes.length}
        </span>
        <ChevronUp size={ICON_SM} className="nodes-card-chevron" aria-hidden="true" />
      </button>
    </section>
  );
}

export function MemberList({ serverId }: { serverId: ServerId }) {
  const members = useStore((s) => s.members[serverId] ?? EMPTY);
  const meId = useStore((s) => s.me?.userId);
  const busy = useStore((s) => s.call !== null || s.voice?.kind === "call");
  const isOwner = useStore((s) => s.servers.find((x) => x.id === serverId)?.isOwner ?? false);
  const [online, offline] = useMemo(() => {
    const byName = (a: Member, b: Member) => a.name.localeCompare(b.name);
    const people = members.filter((m) => !m.isNode);
    return [people.filter((m) => m.online).sort(byName), people.filter((m) => !m.online).sort(byName)];
  }, [members]);

  return (
    <aside className="members" aria-label="Members">
      <div className="members-scroll">
        {online.length > 0 && (
          <section className="member-group">
            <h3>
              Online <span className="faint">{online.length}</span>
            </h3>
            <ul>
              {online.map((m) => (
                <MemberRow key={m.userId} m={m} isMe={m.userId === meId} canCall={!busy} serverId={serverId} canRemove={isOwner} />
              ))}
            </ul>
          </section>
        )}
        {offline.length > 0 && (
          <section className="member-group is-offline">
            <h3>
              Offline <span className="faint">{offline.length}</span>
            </h3>
            <ul>
              {offline.map((m) => (
                <MemberRow key={m.userId} m={m} isMe={m.userId === meId} canCall={!busy} serverId={serverId} canRemove={isOwner} />
              ))}
            </ul>
          </section>
        )}
      </div>
    </aside>
  );
}
