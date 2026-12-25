/**
 * GTFS Validator - Main Thread Wrapper
 *
 * Provides a Promise-based API for validating GTFS feeds using a Web Worker.
 *
 * Usage:
 *   import { GtfsValidator } from '@abasisltd/gtfs-guru-wasm/index.js';
 *
 *   const validator = new GtfsValidator();
 *   const result = await validator.validate(file, { countryCode: 'US' });
 *   console.log(result.isValid, result.errorCount);
 *   validator.terminate();
 */

/**
 * @typedef {Object} ValidationResult
 * @property {string} json - Full validation report as JSON string
 * @property {number} errorCount - Number of errors found
 * @property {number} warningCount - Number of warnings found
 * @property {number} infoCount - Number of info notices
 * @property {boolean} isValid - True if no errors were found
 * @property {number} validationTimeMs - Time taken for validation in milliseconds
 */

/**
 * @typedef {Object} ValidationOptions
 * @property {string} [countryCode] - ISO 3166-1 alpha-2 country code (e.g., "US", "DE")
 * @property {string} [date] - Validation date in YYYY-MM-DD format
 * @property {boolean} [includeHtml] - Whether to build the HTML report as well (default: true)
 */

/**
 * GTFS Validator using Web Worker for non-blocking validation
 */
export class GtfsValidator {
  /**
   * Create a new validator instance
   * @param {string} [workerUrl] - Custom URL to the worker script
   */
  constructor(workerUrl) {
    this.worker = new Worker(
      workerUrl || new URL('./worker.js', import.meta.url),
      { type: 'module' }
    );
    this.pending = new Map();
    this.nextId = 0;
    this.ready = false;
    this.stopError = null;

    this.readyPromise = new Promise((resolve, reject) => {
      this._rejectReady = reject;
      this.worker.onmessage = ({ data: { id, type, payload } }) => {
        if (type === 'ready') {
          this.ready = true;
          resolve();
          return;
        }
        if (type === 'error' && id == null) {
          this._stopWorker(new Error(payload));
          return;
        }

        const handler = this.pending.get(id);
        if (handler) {
          this.pending.delete(id);
          if (type === 'error') {
            handler.reject(new Error(payload));
          } else {
            handler.resolve(payload);
          }
        }
      };
    });
    // Callers can still await the rejection. Initialization may fail before they do.
    this.readyPromise.catch(() => {});

    this.worker.onerror = ({ message }) => {
      this._stopWorker(new Error(message || 'Worker failed'));
    };
  }

  /**
   * Wait for the validator to be ready
   * @returns {Promise<void>}
   */
  async waitUntilReady() {
    await this.readyPromise;
    if (this.stopError) throw this.stopError;
  }

  /**
   * Validate a GTFS ZIP file
   * @param {File|Blob|ArrayBuffer|Uint8Array} input - The GTFS ZIP file
   * @param {ValidationOptions} [options] - Validation options
   * @returns {Promise<ValidationResult>}
   */
  async validate(input, options = {}) {
    await this.waitUntilReady();
    const zipBytes = await this._toArrayBuffer(input);

    return this._send('validate', {
      zipBytes,
      countryCode: options.countryCode,
      date: options.date,
      includeHtml: options.includeHtml,
    });
  }

  /**
   * Validate and compare two GTFS ZIP files
   * @param {File|Blob|ArrayBuffer|Uint8Array} oldInput - Previous feed
   * @param {File|Blob|ArrayBuffer|Uint8Array} newInput - New feed
   * @param {ValidationOptions} [options] - Validation options
   * @returns {Promise<Object>} Semantic feed diff
   */
  async diff(oldInput, newInput, options = {}) {
    await this.waitUntilReady();
    const [oldZipBytes, newZipBytes] = await Promise.all([
      this._toArrayBuffer(oldInput),
      this._toArrayBuffer(newInput),
    ]);
    const result = await this._send('diff', {
      oldZipBytes,
      newZipBytes,
      countryCode: options.countryCode,
      date: options.date,
    });
    return {
      ...result,
      diff: JSON.parse(result.json),
    };
  }

  /**
   * Get the validator version
   * @returns {Promise<string>}
   */
  async version() {
    await this.waitUntilReady();
    return this._send('version');
  }

  /**
   * Terminate the worker
   */
  terminate() {
    this._stopWorker(new Error('Validator terminated'));
  }

  _stopWorker(error) {
    if (this.stopError) return;
    this.stopError = error;
    this.ready = false;
    this.worker.onmessage = null;
    this.worker.onerror = null;
    this.worker.terminate();
    this._rejectReady(error);
    for (const handler of this.pending.values()) {
      handler.reject(error);
    }
    this.pending.clear();
  }

  async _toArrayBuffer(input) {
    if (input instanceof Uint8Array) {
      return input.buffer.slice(input.byteOffset, input.byteOffset + input.byteLength);
    }
    if (input instanceof ArrayBuffer) {
      return input;
    }
    if (input instanceof Blob || input instanceof File) {
      return input.arrayBuffer();
    }
    throw new Error('Input must be a File, Blob, ArrayBuffer, or Uint8Array');
  }

  /**
   * Send a message to the worker and return a promise
   * @private
   */
  _send(type, payload) {
    if (this.stopError) return Promise.reject(this.stopError);

    return new Promise((resolve, reject) => {
      const id = this.nextId++;
      this.pending.set(id, { resolve, reject });
      try {
        this.worker.postMessage({ type, payload, id });
      } catch (error) {
        this.pending.delete(id);
        reject(error);
      }
    });
  }
}

// Re-export direct WASM functions for synchronous usage
export {
  default as init,
  diff_gtfs,
  validate_gtfs,
  validate_gtfs_json,
  version,
} from './gtfs_guru_wasm.js';
