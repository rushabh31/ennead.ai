/** A stand-in `EventSource` over the mock's event log (asyncapi/events.v1.yaml: trace | clock | run). */
type Name = 'trace' | 'clock' | 'run';

export function createEventHub(history: (runId: string) => { seq: number }[]) {
  const streams = new Set<MockEventSource>();

  class MockEventSource extends EventTarget {
    static readonly CONNECTING = 0;
    static readonly OPEN = 1;
    static readonly CLOSED = 2;
    readonly url: string;
    readonly runId: string;
    readyState = 0;
    onopen: ((e: Event) => void) | null = null;
    onerror: ((e: Event) => void) | null = null;
    onmessage: ((e: MessageEvent) => void) | null = null;
    private last = 0;

    constructor(url: string | URL) {
      super();
      this.url = String(url);
      const parsed = new URL(this.url, 'http://localhost');
      this.runId = decodeURIComponent(/\/v1\/runs\/([^/]+)\/events/.exec(parsed.pathname)?.[1] ?? '');
      this.last = Number(parsed.searchParams.get('after') ?? 0);
      streams.add(this);
      // open and replay what already happened, after the caller has attached its listeners
      queueMicrotask(() => {
        if (this.readyState === 2) return;
        this.readyState = 1;
        const open = new Event('open');
        this.onopen?.(open);
        this.dispatchEvent(open);
        for (const e of history(this.runId)) this.send('trace', e, e.seq);
      });
    }

    send(name: Name, data: unknown, seq?: number): void {
      if (this.readyState !== 1) return;
      if (seq !== undefined) {
        if (seq <= this.last) return;
        this.last = seq;
      }
      this.dispatchEvent(
        new MessageEvent(name, { data: JSON.stringify(data), lastEventId: seq === undefined ? '' : String(seq) }),
      );
    }

    close(): void {
      this.readyState = 2;
      streams.delete(this);
    }
  }

  return {
    EventSource: MockEventSource,
    emit(runId: string, name: Name, data: unknown, seq?: number) {
      for (const s of streams) if (s.runId === runId) s.send(name, data, seq);
    },
    closeAll() {
      for (const s of [...streams]) s.close();
    },
  };
}
