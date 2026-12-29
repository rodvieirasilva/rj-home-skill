import { execSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import tailwindcss from '@tailwindcss/vite';
import react from '@vitejs/plugin-react';
import { defineConfig, type Plugin } from 'vite';

function stripTestIds(code: string): string {
  let out = code.replace(/\sdata-testid=(?:"[^"]*"|'[^']*')/g, '');
  const marker = 'data-testid={';
  let idx = out.indexOf(marker);
  while (idx !== -1) {
    let start = idx;
    while (
      start > 0 &&
      (out[start - 1] === ' ' ||
        out[start - 1] === '\t' ||
        out[start - 1] === '\n' ||
        out[start - 1] === '\r')
    ) {
      start--;
    }
    let depth = 0;
    let i = idx + marker.length - 1;
    for (; i < out.length; i++) {
      if (out[i] === '{') depth++;
      else if (out[i] === '}') {
        depth--;
        if (depth === 0) {
          i++;
          break;
        }
      }
    }
    out = out.slice(0, start) + out.slice(i);
    idx = out.indexOf(marker, start);
  }
  return out;
}

function stripTestIdsPlugin(enabled: boolean): Plugin {
  return {
    name: 'strip-data-testid',
    enforce: 'pre',
    transform(code, id) {
      if (!enabled || !/\.(tsx|jsx)$/.test(id) || id.includes('node_modules')) return null;
      const stripped = stripTestIds(code);
      return stripped === code ? null : { code: stripped, map: null };
    },
  };
}

function getGitSha(): string {
  try {
    return execSync('git rev-parse --short=7 HEAD', { encoding: 'utf-8' }).trim();
  } catch {
    return 'dev';
  }
}

function getAppVersion(): string {
  try {
    const pkg = JSON.parse(readFileSync('./package.json', 'utf-8')) as { version?: string };
    return pkg.version || '0.1.0';
  } catch {
    return '0.1.0';
  }
}

const buildTime = `${new Date().toISOString().replace('T', ' ').slice(0, 16)} UTC`;

export default defineConfig(({ command }) => {
  const keepTestIds = process.env.VITE_KEEP_TESTIDS === '1' || command === 'serve';
  return {
    plugins: [stripTestIdsPlugin(!keepTestIds), react(), tailwindcss()],
    define: {
      __APP_VERSION__: JSON.stringify(getAppVersion()),
      __BUILD_TIME__: JSON.stringify(buildTime),
      __GIT_SHA__: JSON.stringify(getGitSha()),
    },
    server: {
      proxy: {
        '/api': 'http://127.0.0.1:8787',
        '/healthz': 'http://127.0.0.1:8787',
        '/readyz': 'http://127.0.0.1:8787',
        '/version': 'http://127.0.0.1:8787',
        '/docs': 'http://127.0.0.1:8787',
        '/openapi.json': 'http://127.0.0.1:8787',
      },
    },
  };
});
