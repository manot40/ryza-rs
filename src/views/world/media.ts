// Cached lazy loaders for small world-map UI images (area thumbnails and 40px icons).
// Full 2048×1152 area plates are decoded straight into GPU textures in `ext/avatar`.
import { RyzaRpg } from 'core';

export { charaIconOf } from '../../components/CharaAvatar';

const areaThumbs = new Map<string, Promise<string | null>>();

export function areaThumbOf(areaId: string): Promise<string | null> {
  let hit = areaThumbs.get(areaId);
  if (!hit) {
    hit = RyzaRpg.areaThumb(areaId).catch(() => null);
    areaThumbs.set(areaId, hit);
  }
  return hit;
}
