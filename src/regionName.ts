/** Shared by the dashboard exit readout and the Proxy Chain subtitle, so both
 *  places render the same region name for one country code. */

/** Country code overrides, kept in sync with nodeGroups.ts REGIONS table. */
const COUNTRY_NAME_OVERRIDES_ZH: Record<string, string> = {
  HK: "香港",
  TW: "台湾",
};

/** Country code → localized region name (zh: "US" → "美国") via CLDR.
 *  Falls back to the raw code on invalid codes / engines without the API. */
function countryDisplayName(cc: string, locale: string): string {
  const code = cc.toUpperCase();
  if (locale !== "en" && COUNTRY_NAME_OVERRIDES_ZH[code]) {
    return COUNTRY_NAME_OVERRIDES_ZH[code];
  }
  try {
    return new Intl.DisplayNames([locale], { type: "region" }).of(code) || cc;
  } catch {
    return cc;
  }
}

export {
  countryDisplayName,
};
