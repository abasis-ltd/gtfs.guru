import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { setImmediate } from 'node:timers/promises';
import vm from 'node:vm';
import { GtfsValidator } from '../website/pkg/index.js';

class TestWorker {
  messages = [];

  emit(data) {
    this.onmessage?.({ data });
  }

  postMessage(message) {
    this.messages.push(message);
  }

  terminate() {}
}

function makeValidator(t) {
  const previousWorker = globalThis.Worker;
  globalThis.Worker = TestWorker;
  const validator = new GtfsValidator();
  t.after(() => {
    validator.terminate();
    globalThis.Worker = previousWorker;
  });
  return validator;
}

test('validate sends only the bytes in a Uint8Array view', { timeout: 3000 }, async (t) => {
  const validator = makeValidator(t);
  const { worker } = validator;
  worker.emit({ type: 'ready' });

  const pending = validator.validate(new Uint8Array([0, 1, 2, 0]).subarray(1, 3));
  await setImmediate();

  const [message] = worker.messages;
  assert.equal(message.type, 'validate');
  assert.deepEqual(new Uint8Array(message.payload.zipBytes), new Uint8Array([1, 2]));
  worker.emit({ id: message.id, type: 'result', payload: { isValid: true } });
  assert.deepEqual(await pending, { isValid: true });
});

test('worker startup error rejects readiness and queued work', { timeout: 3000 }, async (t) => {
  const validator = makeValidator(t);
  const ready = assert.rejects(validator.waitUntilReady(), /Worker failed to load/);
  const pending = assert.rejects(validator.version(), /Worker failed to load/);
  validator.worker.onerror({ message: 'Worker failed to load' });
  await Promise.all([ready, pending]);
  assert.equal(validator.worker.messages.length, 0);
});

test('initialization error sent by the worker rejects readiness', { timeout: 3000 }, async (t) => {
  const validator = makeValidator(t);
  validator.worker.emit({ type: 'error', payload: 'WASM initialization failed' });
  await setImmediate();
  await assert.rejects(validator.waitUntilReady(), /WASM initialization failed/);
});

test('terminate settles calls made before the worker is ready', { timeout: 3000 }, async (t) => {
  const validator = makeValidator(t);
  const pending = assert.rejects(validator.version(), /Validator terminated/);
  validator.terminate();
  await pending;
  await assert.rejects(validator.waitUntilReady(), /Validator terminated/);
  assert.equal(validator.worker.messages.length, 0);
});

test('terminate rejects in-flight calls and prevents new messages', { timeout: 3000 }, async (t) => {
  const validator = makeValidator(t);
  validator.worker.emit({ type: 'ready' });
  const pending = assert.rejects(validator.version(), /Validator terminated/);
  await setImmediate();
  assert.equal(validator.worker.messages.length, 1);

  validator.terminate();
  await pending;
  await assert.rejects(validator.version(), /Validator terminated/);
  assert.equal(validator.worker.messages.length, 1);
});

test('a failed postMessage releases the pending request', async (t) => {
  const validator = makeValidator(t);
  validator.worker.emit({ type: 'ready' });
  t.mock.method(validator.worker, 'postMessage', () => { throw new Error('Cannot send'); });
  await assert.rejects(validator.version(), /Cannot send/);
  assert.equal(validator.pending.size, 0);
});

const threadedWorker = readFileSync(new URL('../website/pkg-mt/worker-mt.js', import.meta.url), 'utf8')
  .replace(/import init, \{[\s\S]*?\} from '\.\/gtfs_guru_wasm\.js';/, '');

for (const failure of [null, 'getter', 'postMessage']) {
  test(`threaded worker frees results when ${failure ?? 'validation succeeds'}`, async () => {
    let freed = 0;
    const messages = [];
    const self = {
      navigator: { hardwareConcurrency: 2 },
      postMessage(message) {
        if (failure === 'postMessage' && message.type === 'result') throw new Error('Clone failed');
        messages.push(message);
      },
    };

    const readJson = () => {
      if (failure === 'getter') throw new Error('Getter failed');
      return '{}';
    };

    vm.runInNewContext(threadedWorker, {
      self, performance, Uint8Array,
      init: async () => {},
      initThreadPool: async () => {},
      // The snapshot in website/ reads the getters until the next release.
      validate_gtfs: () => ({
        get json() { return readJson(); },
        html: '',
        take_json: readJson,
        take_html: () => '',
        free() { freed++; },
      }),
    });

    for (let id = 0; id < 3; id++) {
      await self.onmessage({ data: { id, type: 'validate', payload: { zipBytes: new ArrayBuffer(0) } } });
      assert.equal(freed, id + 1);
      assert.equal(messages.at(-1).id, id);
      assert.equal(messages.at(-1).type, failure ? 'error' : 'result');
    }
  });
}
