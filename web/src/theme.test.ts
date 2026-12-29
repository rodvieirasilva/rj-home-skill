import { afterEach, describe, expect, it, vi } from 'vitest';
import { THEME_STORAGE_KEY, applyTheme, getPreferredTheme, initTheme, toggleTheme } from './theme';

afterEach(() => {
  localStorage.clear();
  document.documentElement.removeAttribute('data-theme');
  window.history.replaceState(null, '', '/');
  vi.restoreAllMocks();
});

describe('theme utilities', () => {
  it('defaults to dark theme and initializes DOM attribute', () => {
    expect(getPreferredTheme()).toBe('dark');
    expect(initTheme()).toBe('dark');
    expect(document.documentElement.getAttribute('data-theme')).toBe('dark');
  });

  it('respects ?theme= query parameter over localStorage', () => {
    localStorage.setItem(THEME_STORAGE_KEY, 'dark');
    window.history.replaceState(null, '', '/?theme=light');
    expect(getPreferredTheme()).toBe('light');
  });

  it('reads stored theme and toggles between dark and light', () => {
    applyTheme('light');
    expect(getPreferredTheme()).toBe('light');
    expect(toggleTheme()).toBe('dark');
    expect(document.documentElement.getAttribute('data-theme')).toBe('dark');
    expect(toggleTheme()).toBe('light');
    expect(localStorage.getItem(THEME_STORAGE_KEY)).toBe('light');
  });

  it('falls back to prefers-color-scheme light when nothing stored', () => {
    vi.stubGlobal('matchMedia', vi.fn().mockReturnValue({ matches: true }));
    expect(getPreferredTheme()).toBe('light');
    vi.unstubAllGlobals();
  });
});
