export {
  ThemeProvider,
  useTheme,
  normalizeTheme,
  normalizeHeroStyle,
  applyThemeToDom,
  readStoredTheme,
  readStoredAccent,
} from "./ThemeContext";

export {
  ACCENTS,
  DEFAULT_ACCENT,
  resolveAccent,
  isValidAccent,
  applyAccentToDom,
  type AccentPreset,
} from "./accents";
