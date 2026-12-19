// Right panel: who is in the server, online first. The shell's right slot sets the width
// and holds the grab bar.

import { MessageSquare, Phone, Server, UserMinus } from "lucide-react";
import { memo, useMemo } from "react";
import type { Member, ServerId } from "../api/types";
import { messageUser, openDialog, removeHostingNode, startCall } from "../store/actions";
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
  // A hosting node reads no messages and takes no calls.
  const items: MenuItem[] = m.isNode
    ? []
    : [
        { label: "Message", icon: <MessageSquare size={ICON_SM} />, onSelect: () => messageUser(m.userId) },
        { label: "Call", icon: <Phone size={ICON_SM} />, onSelect: () => startCall(m.userId), disabled: !m.online || !canCall },
      ];
  if (canRemove && m.isNode) {
    items.push({
      label: "Stop using as hosting node",
      icon: <Server size={ICON_SM} />,
      onSelect: () => void removeHostingNode(serverId, m.userId).catch(() => openDialog({ kind: "hosting-nodes", serverId })),
    });
  }
  if (canRemove && !m.isOwner) {
    if (items.length > 0) items.push("separator");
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
      {(m.isHost || m.isOwner || m.isNode) && (
        <span className="member-tags">
          {m.isNode && <span className="member-tag">Node</span>}
          {m.isHost && <span className="member-tag">Host</span>}
          {m.isOwner && <span className="member-tag">Owner</span>}
        </span>
      )}
    </>
  );
  return (
    <li>
      {isMe || items.length === 0 ? (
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
              {!isMe && !m.isNode && <PersonVolumes userId={m.userId} />}
            </>
          }
        />
      )}
    </li>
  );
});

export function MemberList({ serverId }: { serverId: ServerId }) {
  const members = useStore((s) => s.members[serverId] ?? EMPTY);
  const meId = useStore((s) => s.me?.userId);
  const busy = useStore((s) => s.call !== null || s.voice?.kind === "call");
  const isOwner = useStore((s) => s.servers.find((x) => x.id === serverId)?.isOwner ?? false);
  const [online, offline] = useMemo(() => {
    const byName = (a: Member, b: Member) => a.name.localeCompare(b.name);
    return [members.filter((m) => m.online).sort(byName), members.filter((m) => !m.online).sort(byName)];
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
