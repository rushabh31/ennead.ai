/** Run event stream: strictly increasing seq, gap fill, reconnect state. */
import { openRunStream } from '../../api/sse';
import { fake, FakeEventSource, RUN_ID, setup, tape } from '../helpers/stream';

vi.mock('../../api/client', async (original) => ({
  ...(await original<object>()),
  api: (await import('../helpers/stream')).fake.api,
}));

const flush = () => new Promise((done) => setTimeout(done, 0));

function open(after = 7) {
  const seen = { events: [] as number[], connected: [] as boolean[], clocks: [] as number[], reset: 0 };
  const stream = openRunStream(RUN_ID, after, {
    onEvent: (e) => seen.events.push(e.seq),
    onClock: (c) => seen.clocks.push(c.bar),
    onRun: () => {},
    onConnection: (ok) => seen.connected.push(ok),
    onReset: () => seen.reset++,
  });
  return { stream, seen, source: FakeEventSource.last };
}

beforeEach(() => setup());

test('subscribes after the snapshot sequence', () => {
  const { source } = open(7);
  expect(source.url).toBe(`/v1/runs/${RUN_ID}/events?after=7`);
});

test('applies only strictly increasing sequence numbers', () => {
  const { source, seen } = open(7);
  source.emit('trace', tape[6]);
  source.emit('trace', tape[7]);
  source.emit('trace', tape[7]);
  source.emit('clock', { bar: 11 });
  expect(seen.events).toEqual([8]);
  expect(seen.clocks).toEqual([11]);
});

test('fills a sequence gap from the JSON page before applying later events', async () => {
  fake.handlers.streamRunEvents = () => ({ items: tape.slice(7, 10), last_seq: 10 });
  const { source, seen } = open(7);
  source.emit('trace', tape[9]);
  await flush();
  expect(fake.of('streamRunEvents')[0]!.params).toEqual({ runId: RUN_ID, format: 'json', after: 7 });
  expect(seen.events).toEqual([8, 9, 10]);
});

test('asks for a snapshot reload when the gap can no longer be filled', async () => {
  const { ApiError } = await import('../../api/client');
  fake.handlers.streamRunEvents = () => {
    throw new ApiError(410, 'EXPIRED', 'gone');
  };
  const { source, seen } = open(7);
  source.emit('trace', tape[9]);
  await flush();
  expect(seen.reset).toBe(1);
  expect(seen.events).toEqual([]);
});

test('reports disconnects and reconnects, and close stops the stream', () => {
  const { source, seen, stream } = open();
  source.onerror!(new Event('error'));
  source.onopen!(new Event('open'));
  expect(seen.connected).toEqual([false, true]);
  stream.close();
  expect(source.closed).toBe(true);
});

test('reopens a stream the browser gave up on, from the last applied sequence', () => {
  vi.useFakeTimers();
  const { source, stream } = open(7);
  source.emit('trace', tape[7]);
  source.readyState = 2;
  source.onerror!(new Event('error'));
  vi.advanceTimersByTime(3000);
  expect(FakeEventSource.all).toHaveLength(2);
  expect(FakeEventSource.last.url).toContain('after=8');
  stream.close();
  vi.useRealTimers();
});

test('IN-3 drops replayed events at or below the last seen sequence, live and in a gap fill', async () => {
  fake.handlers.streamRunEvents = () => ({ items: tape.slice(5, 10), last_seq: 10 });
  const { source, seen } = open(7);
  source.emit('trace', tape[7]);
  source.emit('trace', tape[3]);
  source.emit('trace', tape[7]);
  source.emit('trace', tape[9]);
  await flush();
  source.emit('trace', tape[8]);
  expect(seen.events).toEqual([8, 9, 10]);
});

test('R5-12: a stream the server refuses with 401 stops for good instead of retrying every 3 s', async () => {
  vi.useFakeTimers();
  const { ApiError } = await import('../../api/client');
  fake.handlers.streamRunEvents = () => {
    throw new ApiError(401, 'UNAUTHENTICATED', 'Not signed in');
  };
  const { source, seen } = open(7);
  source.readyState = 2;
  source.onerror!(new Event('error'));
  await vi.advanceTimersByTimeAsync(3000);
  const opened = FakeEventSource.all.length;
  // the reconnect probe saw the 401: the stream is closed and nothing reopens it
  expect(FakeEventSource.last.closed).toBe(true);
  FakeEventSource.last.readyState = 2;
  FakeEventSource.last.onerror?.(new Event('error'));
  await vi.advanceTimersByTimeAsync(30_000);
  expect(FakeEventSource.all).toHaveLength(opened);
  expect(fake.of('streamRunEvents')).toHaveLength(1);
  expect(seen.connected.at(-1)).toBe(false);
  vi.useRealTimers();
});

test('an `end` event closes the stream cleanly: no error, no reconnect storm, one listen after the 300 s hint', async () => {
  vi.useFakeTimers();
  const { source, seen, stream } = open(7);
  source.emit('trace', tape[7]);
  source.emit('end', {});
  expect(source.closed).toBe(true);
  // the server closing the connection after `end` raises an error event on some browsers: it is not a failure
  source.onerror?.(new Event('error'));
  await vi.advanceTimersByTimeAsync(299_000);
  expect(FakeEventSource.all).toHaveLength(1);
  expect(seen.connected).not.toContain(false);
  expect(fake.of('streamRunEvents')).toHaveLength(0);
  await vi.advanceTimersByTimeAsync(2_000);
  expect(FakeEventSource.all).toHaveLength(2);
  expect(FakeEventSource.last.url).toContain('after=8');
  stream.close();
  await vi.advanceTimersByTimeAsync(600_000);
  expect(FakeEventSource.all).toHaveLength(2);
  vi.useRealTimers();
});
