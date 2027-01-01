import catalog from "./generated/provider-marks.json";
import type { AppLocale } from "./i18n";
import type { PublicProviderIdentity, ShareProviderCategory } from "./types";

export const PROVIDER_CATEGORY_ORDER = Object.keys(catalog.categories) as ShareProviderCategory[];

// HTTP profiles, Bedrock and OpenCode Zen in the provider and supplier catalogs.
// Cursor's legacy API key has its own verified account and subscription view.
const API_FAMILIES = new Set<string>([
  "family.custom_http", "family.openai_api_key", "family.anthropic_api_key", "family.gemini_api_key",
  "family.openrouter", "family.nvidia", "family.deepseek_api", "family.ollama_cloud",
  "family.aws_bedrock_aksk", "family.aws_bedrock_api_key", "family.opencode_zen",
  "family.kimi_coding_api_key", "family.zhipu_glm_cn", "family.zhipu_glm_global",
  "family.bailian_coding_plan_cn", "family.bailian_coding_plan_global",
  "family.minimax_cn", "family.minimax_global", "family.volcengine_coding_plan",
  "family.xiaomi_mimo_token_plan", "family.xiaomi_mimo_token_plan_sgp",
] satisfies (keyof typeof catalog.families)[]);

export function apiProviderFamily(identity?: PublicProviderIdentity) {
  const id = identity?.familyId;
  return id && Object.hasOwn(catalog.families, id) ? API_FAMILIES.has(id) : undefined;
}

export function providerCategory(identity?: PublicProviderIdentity): ShareProviderCategory {
  return identity?.schemaVersion === 1 && Object.hasOwn(catalog.categories, identity.category)
    ? identity.category as ShareProviderCategory : "unknown";
}

export function providerCategoryLabel(category: ShareProviderCategory, locale: AppLocale): string {
  const labels = catalog.categories[category];
  return locale === "zh-CN" ? labels.zh : labels.en;
}

/** The localized label of a key that may not be a known category at all. */
export function providerCategoryKeyLabel(key: string, locale: AppLocale): string | undefined {
  return Object.hasOwn(catalog.categories, key) ? providerCategoryLabel(key as ShareProviderCategory, locale) : undefined;
}

/** A stand-in identity for a whole category, so its filter tab can show the category's logo. */
export function providerCategoryIdentity(category: ShareProviderCategory, locale: AppLocale): PublicProviderIdentity {
  const families = Object.values(catalog.families).filter((item) => item.category === category);
  const family = families.find((item) => item.icon === category) ?? families[0];
  return {
    schemaVersion: 1,
    category,
    displayName: providerCategoryLabel(category, locale),
    icon: family?.icon,
    catalogVersion: catalog.catalogVersion,
  };
}

export function providerLogo(identity?: PublicProviderIdentity) {
  if (!identity || identity.schemaVersion !== 1 || !identity.icon) return null;
  const key = identity.icon.trim().toLowerCase().replace(/[\s_]+/g, "-");
  if (!Object.hasOwn(catalog.icons, key)) return null;
  const asset = (catalog.icons as Record<string, { mode: string; content: string; defaultColor?: string }>)[key];
  return {
    key,
    label: identity.displayName,
    ...asset,
    color: identity.iconColor?.trim() || (asset.defaultColor !== "currentColor" ? asset.defaultColor : undefined),
  };
}

export function providerInitials(name: string) {
  return name.split(" ").map((word) => word[0]).join("").toUpperCase().slice(0, 2);
}
