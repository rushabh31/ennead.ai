/** Owner: F1. Open event streams. A paper/live switch closes every one of them. */
type Closable = { close: () => void };

const open = new Set<Closable>();

/** Registers a stream; the returned function closes and forgets it. */
export function trackStream(stream: Closable): () => void {
  open.add(stream);
  return () => {
    open.delete(stream);
    stream.close();
  };
}

export function closeStreams(): void {
  open.forEach((s) => s.close());
  open.clear();
}
