import encore from "./i18n-catalogs/en/core";
import enmarket from "./i18n-catalogs/en/market";
import enshare_market from "./i18n-catalogs/en/share-market";
import enclient_market from "./i18n-catalogs/en/client-market";
import envouchers from "./i18n-catalogs/en/vouchers";
import enclients from "./i18n-catalogs/en/clients";
import enaccount from "./i18n-catalogs/en/account";
import ensettings from "./i18n-catalogs/en/settings";
import enoperations from "./i18n-catalogs/en/operations";
import enmetrics from "./i18n-catalogs/en/metrics";
import engateway from "./i18n-catalogs/en/gateway";
import enproviders from "./i18n-catalogs/en/providers";
import enother from "./i18n-catalogs/en/other";
import zhcore from "./i18n-catalogs/zh-CN/core";
import zhmarket from "./i18n-catalogs/zh-CN/market";
import zhshare_market from "./i18n-catalogs/zh-CN/share-market";
import zhclient_market from "./i18n-catalogs/zh-CN/client-market";
import zhvouchers from "./i18n-catalogs/zh-CN/vouchers";
import zhclients from "./i18n-catalogs/zh-CN/clients";
import zhaccount from "./i18n-catalogs/zh-CN/account";
import zhsettings from "./i18n-catalogs/zh-CN/settings";
import zhoperations from "./i18n-catalogs/zh-CN/operations";
import zhmetrics from "./i18n-catalogs/zh-CN/metrics";
import zhgateway from "./i18n-catalogs/zh-CN/gateway";
import zhproviders from "./i18n-catalogs/zh-CN/providers";
import zhother from "./i18n-catalogs/zh-CN/other";
export { interpolate } from "./i18n";
import { registerMessages } from "./i18n";
import type { AppLocale, MessageKey } from "./i18n";
export type { AppLocale, MessageKey, MessageValues } from "./i18n";
const values = {
  en: {...encore,...enmarket,...enshare_market,...enclient_market,...envouchers,...enclients,...enaccount,...ensettings,...enoperations,...enmetrics,...engateway,...enproviders,...enother},
  "zh-CN": {...zhcore,...zhmarket,...zhshare_market,...zhclient_market,...zhvouchers,...zhclients,...zhaccount,...zhsettings,...zhoperations,...zhmetrics,...zhgateway,...zhproviders,...zhother},
};
// Runtime helpers and rendered components read the lazy catalogs.
registerMessages("en", values.en);
registerMessages("zh-CN", values["zh-CN"]);
export const messages = values as Record<AppLocale, Record<MessageKey, string>>;
