const REPO_URL = 'https://github.com/rodvieirasilva/rj-home-skill';

export function Footer() {
  const version = typeof __APP_VERSION__ !== 'undefined' ? __APP_VERSION__ : '0.1.0';
  const sha = typeof __GIT_SHA__ !== 'undefined' ? __GIT_SHA__ : 'dev';
  const built = typeof __BUILD_TIME__ !== 'undefined' ? __BUILD_TIME__ : '';
  const commitUrl = sha !== 'dev' ? `${REPO_URL}/commit/${sha}` : REPO_URL;

  return (
    <footer className="mt-auto border-t border-slate-200 dark:border-slate-800 py-4 px-4 text-xs text-slate-500 dark:text-slate-400">
      <div className="max-w-6xl mx-auto flex flex-wrap items-center justify-between gap-2">
        <a
          href={commitUrl}
          target="_blank"
          rel="noopener noreferrer"
          className="font-mono hover:text-blue-600 dark:hover:text-blue-400 hover:underline"
        >
          v{version} · {sha} {built ? `· ${built}` : ''}
        </a>
        <div className="flex items-center gap-4">
          <a href="/docs" className="hover:underline">
            /docs
          </a>
          <a href="/openapi.json" className="hover:underline">
            /openapi.json
          </a>
          <a href="/metrics" className="hover:underline">
            /metrics
          </a>
        </div>
      </div>
    </footer>
  );
}
