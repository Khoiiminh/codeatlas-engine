// Keep Node's structured events, including non-enumerable Error properties.
function plain(value, seen = new Set()) {
    if (value === null || typeof value !== "object") return value;
    if (seen.has(value)) return "[circular]";
    seen.add(value);
    const result = Array.isArray(value) ? [] : {};
    for (const key of Object.getOwnPropertyNames(value)) result[key] = plain(value[key], seen);
    seen.delete(value);
    return result;
}

export default async function* reporter(events) {
    for await (const event of events) yield JSON.stringify(plain(event)) + "\n";
}
