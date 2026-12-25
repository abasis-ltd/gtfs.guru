/**
 * GTFS Validator Web Worker — multithreaded (wasm threads) variant.
 *
 * Same message protocol as worker.js, but after init() it spins up a
 * wasm-bindgen-rayon thread pool (backed by nested Web Workers). The rayon
 * pool parallelizes CSV parsing (stop_times) and the validator run.
 *
 * Requires a cross-origin-isolated page (COOP: same-origin + COEP:
 * require-corp) so SharedArrayBuffer is available. The site only loads this
 * worker when crossOriginIsolated is true; otherwise it uses ../pkg/worker.js.
 */

import init, {
  diff_gtfs,
  validate_gtfs,
  version,
  initThreadPool,
} from './gtfs_guru_wasm.js';

let initializationPromise;

// Cap the pool: beyond ~8 workers the marginal gain fades while per-thread
// stack memory keeps growing, which matters for large feeds in wasm32.
const MAX_THREADS = 8;

function ensureInitialized() {
  if (!initializationPromise) {
    initializationPromise = (async () => {
      await init();
      const threads = Math.max(
        1,
        Math.min(MAX_THREADS, self.navigator?.hardwareConcurrency || 4),
      );
      // Must run before any rayon parallel iterator, or the first one panics.
      await initThreadPool(threads);
    })();
  }
  return initializationPromise;
}

self.onmessage = async (event) => {
  const { type, payload, id } = event.data;

  try {
    await ensureInitialized();

    switch (type) {
      case 'validate': {
        const { zipBytes, countryCode, date, includeHtml = true } = payload;
        const startTime = performance.now();

        const result = validate_gtfs(
          new Uint8Array(zipBytes),
          countryCode || null,
          date || null,
          includeHtml,
        );

        try {
          const elapsed = performance.now() - startTime;
          self.postMessage({
            id,
            type: 'result',
            payload: {
              json: result.take_json(),
              html: result.take_html(),
              errorCount: result.error_count,
              warningCount: result.warning_count,
              infoCount: result.info_count,
              isValid: result.is_valid,
              truncated: result.truncated,
              validationTimeMs: elapsed,
            },
          });
        } finally {
          result.free();
        }
        break;
      }

      case 'diff': {
        const { oldZipBytes, newZipBytes, countryCode, date } = payload;
        const startTime = performance.now();
        const json = diff_gtfs(
          new Uint8Array(oldZipBytes),
          new Uint8Array(newZipBytes),
          countryCode || null,
          date || null,
        );
        self.postMessage({
          id,
          type: 'diff-result',
          payload: {
            json,
            comparisonTimeMs: performance.now() - startTime,
            runtime: 'multi-threaded',
          },
        });
        break;
      }

      case 'version': {
        self.postMessage({ id, type: 'version', payload: version() });
        break;
      }

      default:
        self.postMessage({
          id,
          type: 'error',
          payload: `Unknown message type: ${type}`,
        });
    }
  } catch (error) {
    self.postMessage({
      id,
      type: 'error',
      payload: error instanceof Error ? error.message : String(error),
    });
  }
};

// Initialize eagerly and only claim readiness once the module and its rayon
// pool can actually validate. Announcing readiness at module load hid every
// startup failure until the first feed arrived, where a dead worker is
// indistinguishable from one that ran out of memory on a large feed.
ensureInitialized()
  .then(() => self.postMessage({ type: 'ready', payload: { runtime: 'multi-threaded' } }))
  .catch((error) => self.postMessage({
    type: 'error',
    payload: error instanceof Error ? error.message : String(error),
  }));
