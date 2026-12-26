import { Platform, useColorScheme } from 'react-native';

/** A fixed-width font on both platforms, for ids, hex and JSON. */
export const monospace = Platform.select({
  ios: 'Menlo',
  default: 'monospace',
});

export interface Palette {
  background: string;
  surface: string;
  border: string;
  text: string;
  muted: string;
  accent: string;
  accentText: string;
  inputBackground: string;
  ok: string;
  error: string;
  running: string;
  idle: string;
  code: string;
}

export const light: Palette = {
  background: '#f2f3f5',
  surface: '#ffffff',
  border: '#d0d4da',
  text: '#111418',
  muted: '#5f6b7a',
  accent: '#008de4',
  accentText: '#ffffff',
  inputBackground: '#f8f9fb',
  ok: '#1b7f3b',
  error: '#c0262d',
  running: '#b26b00',
  idle: '#8a94a3',
  code: '#eef1f4',
};

const dark: Palette = {
  background: '#0d1014',
  surface: '#171b21',
  border: '#2c333d',
  text: '#e8ebef',
  muted: '#9aa5b4',
  accent: '#3aa9f0',
  accentText: '#0d1014',
  inputBackground: '#11151a',
  ok: '#4cc26f',
  error: '#ff6b6b',
  running: '#f0a73a',
  idle: '#6c7685',
  code: '#0f1317',
};

export function usePalette(): Palette {
  return useColorScheme() === 'dark' ? dark : light;
}
