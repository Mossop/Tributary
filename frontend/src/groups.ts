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
