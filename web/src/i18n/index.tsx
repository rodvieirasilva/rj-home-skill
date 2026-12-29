import { type ReactNode, createContext, useCallback, useContext, useMemo, useState } from 'react';
import { type MessageKey, en } from './en';
import { ptBR } from './pt-BR';

export type Language = 'en' | 'pt-BR';

const LANG_STORAGE_KEY = 'rj_home_lang';

const dictionaries: Record<Language, Record<MessageKey, string>> = {
  en,
  'pt-BR': ptBR,
};

function interpolate(text: string, vars?: Record<string, string | number>): string {
  if (!vars) return text;
  return Object.entries(vars).reduce(
    (acc, [name, value]) => acc.replaceAll(`{${name}}`, String(value)),
    text,
  );
}

export function detectInitialLanguage(): Language {
  try {
    const saved = localStorage.getItem(LANG_STORAGE_KEY);
    if (saved === 'en' || saved === 'pt-BR') return saved;
  } catch {
    // Ignore storage access errors.
  }
  if (typeof navigator !== 'undefined' && navigator.language?.toLowerCase().startsWith('pt')) {
    return 'pt-BR';
  }
  return 'en';
}

export interface I18nValue {
  language: Language;
  setLanguage: (lang: Language) => void;
  t: (key: MessageKey, vars?: Record<string, string | number>) => string;
}

const I18nContext = createContext<I18nValue>({
  language: 'en',
  setLanguage: () => {},
  t: (key, vars) => interpolate(en[key] ?? key, vars),
});

export function I18nProvider({
  children,
  initialLanguage,
}: {
  children: ReactNode;
  initialLanguage?: Language;
}) {
  const [language, setLangState] = useState<Language>(
    () => initialLanguage ?? detectInitialLanguage(),
  );

  const setLanguage = useCallback((lang: Language) => {
    setLangState(lang);
    try {
      localStorage.setItem(LANG_STORAGE_KEY, lang);
    } catch {
      // Ignore storage write errors.
    }
  }, []);

  const value = useMemo<I18nValue>(
    () => ({
      language,
      setLanguage,
      t: (key, vars) => interpolate(dictionaries[language][key] ?? en[key] ?? key, vars),
    }),
    [language, setLanguage],
  );

  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
}

export function useI18n(): I18nValue {
  return useContext(I18nContext);
}

export type { MessageKey };
