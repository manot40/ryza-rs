// Cached circular character portrait backed by `RyzaRpg.charaIcon(id)`.
// Shared across the Sidebar header, ChatLog, NpcSheet, and WorldMap.
import { cn } from 'cn';
import { effect, Image, linkedSignal, View } from 'nsh';
import { RyzaRpg } from 'core';

const charaIcons = new Map<string, Promise<string | null>>();

/** Loads (and caches) a character portrait data URI from Rust. */
export function charaIconOf(npcId: string): Promise<string | null> {
  let hit = charaIcons.get(npcId);
  if (!hit) {
    hit = RyzaRpg.charaIcon(npcId).catch(() => null);
    charaIcons.set(npcId, hit);
  }
  return hit;
}

export interface CharaAvatarProps {
  id: string;
  /** Diameter in points (default 32). */
  size?: number;
  class?: string;
  testID?: string;
}

/** A circular portrait image with a muted fallback while loading. */
export function CharaAvatar(props: CharaAvatarProps) {
  const src = linkedSignal<string | null>(() => {
    void props.id;
    return null;
  });
  effect(() => {
    const id = props.id;
    void charaIconOf(id).then((uri) => {
      if (props.id === id) src.set(uri);
    });
  });
  const size = () => props.size ?? 32;
  return (
    <View
      testID={props.testID}
      class={cn('shrink-0 overflow-hidden rounded-full border border-gold/40 bg-muted', props.class)}
      style={{ width: size(), height: size() }}>
      <If when={src()}>{(uri) => <Image src={uri()} class="size-full object-cover" />}</If>
    </View>
  );
}
