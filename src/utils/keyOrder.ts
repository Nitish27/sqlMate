// A JavaScript object always lists names that are whole numbers ("0", "2024") first, in numeric order, whatever
// order they were written or stored in. Documents pass through plain objects in the interface, so such names can move.

/** A name JavaScript moves to the front of an object: an array index. */
export const isIndexName = (name: string) => /^(?:0|[1-9]\d{0,9})$/.test(name) && Number(name) < 2 ** 32 - 1;

/** The first name that an object built from `names`, in this order, would list elsewhere, and the name it would follow. */
export function movedName(names: readonly string[]): { name: string; after: string } | null {
  let lastIndex: string | null = null;
  let firstOther: string | null = null;
  for (const name of names) {
    if (!isIndexName(name)) {
      firstOther ??= name;
      continue;
    }
    if (firstOther !== null) return { name, after: firstOther };
    if (lastIndex !== null && Number(name) < Number(lastIndex)) return { name, after: lastIndex };
    lastIndex = name;
  }
  return null;
}

/** For an object read from the server, whose stored order is already lost: one that holds such a name among others may have had another order. */
export const mayHaveMoved = (names: readonly string[]) => names.length > 1 && names.some(isIndexName);
