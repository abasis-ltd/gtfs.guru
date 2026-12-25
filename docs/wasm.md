# WebAssembly (WASM) Usage Guide

The GTFS Validator can run entirely in the browser using WebAssembly. No server required - all validation happens locally in the user's browser.

## Installation

### npm / yarn / pnpm

```bash
npm install @abasisltd/gtfs-guru-wasm
# or
yarn add @abasisltd/gtfs-guru-wasm
# or
pnpm add @abasisltd/gtfs-guru-wasm
```

### CDN

```html
<script type="module">
  import init, { validate_gtfs } from 'https://unpkg.com/@abasisltd/gtfs-guru-wasm/gtfs_guru_wasm.js';
</script>
```

Or use jsDelivr:

```html
<script type="module">
  import init, { validate_gtfs } from 'https://cdn.jsdelivr.net/npm/@abasisltd/gtfs-guru-wasm/gtfs_guru_wasm.js';
</script>
```

## Quick Start

### Browser (ES Modules)

```javascript
import init, { validate_gtfs, version } from '@abasisltd/gtfs-guru-wasm';

async function main() {
  // Initialize WASM module (required once)
  await init();

  console.log('Validator version:', version());

  // Get file from input
  const input = document.getElementById('gtfs-file');
  const file = input.files[0];
  const bytes = new Uint8Array(await file.arrayBuffer());

  // Validate
  const result = validate_gtfs(bytes, 'US');

  console.log('Valid:', result.is_valid);
  console.log('Errors:', result.error_count);
  console.log('Warnings:', result.warning_count);

  // Parse detailed notices
  const notices = JSON.parse(result.json);
  notices.forEach(notice => {
    console.log(`[${notice.severity}] ${notice.code}: ${notice.message}`);
  });
}

main();
```

### Node.js

```javascript
import { readFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import init, { validate_gtfs } from '@abasisltd/gtfs-guru-wasm';

async function main() {
  const require = createRequire(import.meta.url);
  const wasmPath = require.resolve(
    '@abasisltd/gtfs-guru-wasm/gtfs_guru_wasm_bg.wasm'
  );
  await init({ module_or_path: await readFile(wasmPath) });

  const bytes = await readFile('gtfs.zip');
  const result = validate_gtfs(new Uint8Array(bytes));

  console.log('Valid:', result.is_valid);
  console.log(JSON.parse(result.json));
}

main();
```

### Using Web Worker (Recommended for UI)

For better user experience, use the Web Worker to avoid blocking the main thread:

```javascript
import { GtfsValidator } from '@abasisltd/gtfs-guru-wasm/index.js';

const validator = new GtfsValidator();

// Wait for initialization
await validator.waitUntilReady();

// Validate a file (non-blocking)
const result = await validator.validate(file, { countryCode: 'US' });

console.log('Valid:', result.isValid);
console.log('Errors:', result.errorCount);
console.log('Time:', result.validationTimeMs, 'ms');

// Clean up when done
validator.terminate();
```

## API Reference

### `init(): Promise<void>`

Initialize the WASM module. Must be called once before using other functions.

### `version(): string`

Returns the validator version string.

### `validate_gtfs(bytes, countryCode?, date?, includeHtml?): ValidationResult`

Validates a GTFS ZIP file.

**Parameters:**

- `bytes: Uint8Array` - Raw bytes of the GTFS ZIP file
- `countryCode?: string` - Optional ISO 3166-1 alpha-2 country code (e.g., "US", "DE", "RU")
- `date?: string` - Optional validation date in YYYY-MM-DD format
- `includeHtml?: boolean` - Pass `false` if you do not need the HTML report (default: `true`)

**Returns:** `ValidationResult` object with:

- `json: string` - Full validation report as JSON
- `html: string` - Full validation report as HTML, empty if `includeHtml` is `false`
- `error_count: number` - Number of errors
- `warning_count: number` - Number of warnings
- `info_count: number` - Number of info notices
- `is_valid: boolean` - True if no errors
- `timings_json: string` - Aggregate loading, per-table parsing, indexing, and
  per-validator timings as JSON

### `validate_gtfs_json(bytes, countryCode?, date?): string`

Same as `validate_gtfs` but returns only the JSON string.

### `GtfsValidator` Class

Web Worker wrapper for non-blocking validation:

```typescript
class GtfsValidator {
  constructor(workerUrl?: string);
  waitUntilReady(): Promise<void>;
  validate(
    input: File | Blob | ArrayBuffer | Uint8Array,
    options?: { countryCode?: string; date?: string; includeHtml?: boolean }
  ): Promise<ValidationResult>;
  version(): Promise<string>;
  terminate(): void;
}
```

## Bundler Configuration

### Webpack 5

```javascript
// webpack.config.js
module.exports = {
  experiments: {
    asyncWebAssembly: true,
  },
};
```

### Vite

```javascript
// vite.config.js
import { defineConfig } from 'vite';

export default defineConfig({
  optimizeDeps: {
    exclude: ['@abasisltd/gtfs-guru-wasm']
  }
});
```

### Next.js

```javascript
// next.config.js
module.exports = {
  webpack: (config) => {
    config.experiments = {
      ...config.experiments,
      asyncWebAssembly: true,
    };
    return config;
  }
};
```

### Rollup

```javascript
// rollup.config.js
import { wasm } from '@rollup/plugin-wasm';

export default {
  plugins: [wasm()]
};
```

## TypeScript Support

TypeScript definitions are included. Import types like this:

```typescript
import type { ValidationResult } from '@abasisltd/gtfs-guru-wasm';
```

## Memory Considerations

WASM runs in a limited memory environment. For large GTFS feeds:

1. **File Size Limits**: Browser validation accepts up to 150 MB compressed and
   700 MB total uncompressed data. Both limits are checked before parsing.

2. **Web Worker**: Always use the Web Worker for files over 10MB to avoid UI freezing.

3. **Free Results**: Call `result.free()` once you have read a `ValidationResult`. The next feed can then use the same memory again. `GtfsValidator` does this for you.

4. **Server-Side**: For very large feeds (>200MB), consider server-side validation with the CLI or REST API.

The uncompressed limit remains essential because ZIP size alone is misleading.
For example, a feed near the compressed-size ceiling may still exceed the
700 MB uncompressed limit. The central-directory guard rejects it before
parsing, including smaller but highly compressed archives.

CSV members are streamed from the ZIP directly into the sequential parser, so
the browser does not retain a second full uncompressed copy of large tables.
Validation notices are bounded to 1,000 retained samples per code and severity;
`totalNotices` and the summary severity counts remain exact.

## Threads benchmark

On Apple M3 Pro / Chrome 150, three runs of `paris.zip` (10 MB compressed,
89 MB uncompressed) averaged 2.242 s single-threaded and 1.818 s with parallel
validators, a 1.23x speedup. Reports matched exactly by SHA-256. Parallel CSV
deserialization was disabled for WASM after it exceeded a five-minute timeout
on the same feed due to shared interner contention; native builds retain it.

## Browser Compatibility

| Browser | Minimum Version | With `GtfsValidator` |
|---------|----------------|----------------------|
| Chrome  | 75+ | 80+ |
| Firefox | 79+ | 114+ |
| Safari  | 15+ | 15+ |
| Edge    | 79+ | 80+ |

The module needs bulk memory operations and `GtfsValidator` needs module
workers. The npm package uses neither SIMD nor threads.

## Error Handling

```javascript
try {
  await init();
  const result = validate_gtfs(bytes);
  // ...
} catch (error) {
  if (error instanceof WebAssembly.RuntimeError) {
    console.error('WASM runtime error:', error.message);
  } else if (error.message.includes('memory')) {
    console.error('Out of memory - file too large');
  } else {
    console.error('Validation error:', error);
  }
}
```

## Building from Source

```bash
# Install wasm-pack
curl https://rustwasm.github.io/wasm-pack/installer/init.sh -sSf | sh

# Build for web
wasm-pack build crates/gtfs_validator_wasm --target web --release

# Build for browsers with WebAssembly threads (nightly + rust-src required)
RUSTFLAGS='-C target-feature=+atomics,+bulk-memory,+mutable-globals,+simd128 -C link-arg=--shared-memory -C link-arg=--max-memory=4294901760 -C link-arg=--import-memory -C link-arg=--export=__wasm_init_tls -C link-arg=--export=__tls_size -C link-arg=--export=__tls_align -C link-arg=--export=__tls_base' \
  rustup run nightly-2026-03-01 wasm-pack build crates/gtfs_validator_wasm --target web \
  --release --out-dir pkg-mt -- \
  --features threads -Z build-std=panic_abort,std

# Build for Node.js
wasm-pack build crates/gtfs_validator_wasm --target nodejs --release --out-dir pkg-node

# Or use the build script
./scripts/build-wasm.sh
```

The threaded package is selected automatically when the page is cross-origin
isolated (`COOP: same-origin` and `COEP: require-corp`) and
`SharedArrayBuffer` is available. Otherwise the worker uses the portable
single-threaded package. Use the included Caddy, Nginx, or Cloudflare Pages
headers to enable threads.

## Demo

See the interactive demo at `crates/gtfs_validator_wasm/demo/index.html` or try it online (after npm publish).
