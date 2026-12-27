import type { Group, Reference } from "./api.ts";

/** The title a group shows without one the user gave it: the summary of its
 * items if it has several, otherwise its lead's, which is the user's name for
 * that item if it has one. */
export function defaultTitle(group: Group): string {
  let summary = group.items.length > 1 ? group.summary : null;
  return summary ?? group.items[0].title;
}

/** What references are compared by. */
function key(reference: Reference): string {
  return `${reference.source}:${reference.id}`;
}

/** `references` with each one's label the first its group's items give it,
 * lead first, as items may label the same reference differently. */
function withGroupLabels(group: Group, references: Reference[]): Reference[] {
  let labels = new Map<string, string>();
  for (let item of group.items) {
    for (let reference of item.references) {
      if (reference.label && !labels.has(key(reference))) {
        labels.set(key(reference), reference.label);
      }
    }
  }
  return references.map((reference) => ({
    ...reference,
    label: labels.get(key(reference)) ?? null,
  }));
}

/** A group's references for its row: those on every one of its items, in
 * the lead's order, each once, labelled by `withGroupLabels`. References to
 * the group's items themselves (their first), wherever they appear, are left
 * out, so an item on its own shows the rest of its references. */
export function groupReferences(group: Group): Reference[] {
  let members = new Set(
    group.items.flatMap((item) => item.references.slice(0, 1).map(key)),
  );
  let [lead, ...others] = group.items;
  let otherKeys = others.map(
    (item) => new Set(item.references.slice(1).map(key)),
  );
  let seen = new Set<string>();
  let references = (lead?.references.slice(1) ?? []).filter((reference) => {
    let k = key(reference);
    if (
      members.has(k) ||
      seen.has(k) ||
      !otherKeys.every((keys) => keys.has(k))
    ) {
      return false;
    }
    seen.add(k);
    return true;
  });
  return withGroupLabels(group, references);
}

/** A group's references for its drawer, which lists its items: `shared`,
 * those on more than one item, and `byItem`, each item's others, in the
 * order of `group.items`. Each is listed once. `shared` ones are labelled
 * by `withGroupLabels`, and each item's keep their own labels. References to
 * the group's items themselves (their first), wherever they appear, are left
 * out. */
export function drawerReferences(group: Group): {
  shared: Reference[];
  byItem: Reference[][];
} {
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
    shared: withGroupLabels(group, shared),
    byItem: byItem.map((references) =>
      references.filter((reference) => !isShared(reference)),
    ),
  };
}
