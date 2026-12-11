import type { Group, Reference } from "./api.ts";

/** The title a group shows without one the user gave it: the summary of its
 * items if it has several here (a context may show only some of them),
 * otherwise its lead's. */
export function defaultTitle(group: Group): string {
  let summary = group.items.length > 1 ? group.summary : null;
  return summary ?? group.items[0].title;
}

/** Every reference of a group's items, each once: first the items other
 * than the lead, by their references to themselves (their first), then the
 * rest of the references. The lead's reference to itself is left out.
 *
 * References to items that their services don't name or link (e.g. Gmail
 * threads) take the item's title, link and icon. */
export function groupReferences(group: Group): Reference[] {
  let [lead, ...others] = group.items;
  let seen = new Set<string>();
  let fresh = (reference: Reference) => {
    let key = `${reference.source}:${reference.id}`;
    if (seen.has(key)) {
      return false;
    }
    seen.add(key);
    return true;
  };
  if (lead?.references.length) {
    fresh(lead.references[0]);
  }
  let items = others.flatMap((item) => {
    let reference = item.references[0];
    if (!reference || !fresh(reference)) {
      return [];
    }
    return [
      {
        ...reference,
        name: reference.name ?? item.title,
        url: reference.url ?? item.link ?? item.url,
        icon: reference.icon ?? item.icon,
      },
    ];
  });
  let rest = group.items
    .flatMap((item) => item.references.slice(1))
    .filter(fresh);
  return [...items, ...rest];
}

/** A group's references for its drawer, which lists its items: `shared`,
 * those on more than one item, and `byItem`, each item's others, in the
 * order of `group.items`. Each is listed once. References to the group's
 * items themselves (their first), wherever they appear, are left out. */
export function drawerReferences(group: Group): {
  shared: Reference[];
  byItem: Reference[][];
} {
  let key = (reference: Reference) => `${reference.source}:${reference.id}`;
  let members = new Set(
    group.items.flatMap((item) => item.references.slice(0, 1).map(key)),
  );
  // Each item's references, once each.
  let byItem = group.items.map((item) => {
    let seen = new Set<string>();
    return item.references.slice(1).filter((reference) => {
      let k = key(reference);
      if (members.has(k) || seen.has(k)) {
        return false;
      }
      seen.add(k);
      return true;
    });
  });
  let counts = new Map<string, number>();
  for (let reference of byItem.flat()) {
    counts.set(key(reference), (counts.get(key(reference)) ?? 0) + 1);
  }
  let isShared = (reference: Reference) => counts.get(key(reference))! > 1;
  let seen = new Set<string>();
  let shared = byItem.flat().filter((reference) => {
    if (!isShared(reference) || seen.has(key(reference))) {
      return false;
    }
    seen.add(key(reference));
    return true;
  });
  return {
    shared,
    byItem: byItem.map((references) =>
      references.filter((reference) => !isShared(reference)),
    ),
  };
}
