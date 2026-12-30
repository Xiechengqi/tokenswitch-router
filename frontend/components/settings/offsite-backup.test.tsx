import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { interpolate, messages, type MessageKey, type MessageValues } from "@/lib/i18n-all";
import type { DatabaseBackup, OffsiteBackup } from "@/lib/types";
import { formatDateTime } from "@/lib/utils";
import { backupState, DatabaseBackupStatus } from "./database-backup";
import { OffsiteBackupStatus } from "./offsite-backup";
import { FingerprintCheck, fingerprintCommand, keyCommand, SetupCode } from "./offsite-backup-instructions";

const publicKey = "ssh-ed25519 " + "A".repeat(68);
const settings = { host: "backup." + "x".repeat(60) + ".test", port: 22, username: "backup", directory: "copies", daily: 14, limitGb: 20 };
const data: OffsiteBackup = {
  enabled: true, uploading: false, count: 3, bytes: 38 * 1024 ** 2, publicKey, settings,
  lastSuccess: 1700000000, fileAt: 1699999900, failure: null, reason: null,
};
const local: DatabaseBackup = { running: false, turso: false, directory: "local", keyFiles: ["secret-key"], failure: null, files: [], offsite: data };

test("only the public key enters a restricted, append-only command", () => {
  const command = keyCommand(publicKey);
  const block = renderToStaticMarkup(<SetupCode>{command}</SetupCode>);
  assert.match(block, /select-all.*wrap-anywhere/);
  assert.ok(block.includes(publicKey));
  assert.ok(command.includes('restrict,command="internal-sftp" ' + publicKey));
  assert.match(command, /mkdir -p ~\/.ssh.*>> ~\/.ssh\/authorized_keys/);
  for (const value of [null, "", "key", publicKey + "'; echo hi", publicKey + "\n", publicKey + " comment"]) {
    assert.equal(keyCommand(value), "");
  }
  assert.equal(fingerprintCommand, "ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub");
  assert.equal(backupState({ ...local, offsite: { ...data, uploading: true } }).poll, true);
  assert.equal(backupState({ ...local, turso: true, offsite: { ...data, uploading: true } }).poll, false);
});

for (const locale of ["zh-CN", "en"] as const) {
  const t = (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
  const render = (overrides: Partial<OffsiteBackup>) => renderToStaticMarkup(
    <OffsiteBackupStatus data={{ ...data, ...overrides }} locale={locale} t={t} />,
  );
  test(`offsite status, failures and separate keys in ${locale}`, () => {
    const fingerprint = "SHA256:" + "a".repeat(43);
    const verify = renderToStaticMarkup(<FingerprintCheck fingerprint={fingerprint} t={t} />);
    assert.ok(verify.includes(fingerprintCommand) && verify.includes(fingerprint));
    assert.ok(verify.includes(t("version.offsite.verify")));
    assert.equal(verify.match(/wrap-anywhere/g)?.length, 2);
    const visible = render({ uploading: true });
    for (const text of [settings.host, "wrap-anywhere", "38 MB", t("version.backup.count", { count: 3 }),
      t("version.offsite.uploading"), formatDateTime(1700000000000, locale)]) assert.ok(visible.includes(text));
    const failed = render({ failure: { at: 1700300000, reason: "limit_too_small" } });
    assert.ok(failed.includes(t("version.offsite.error.limit_too_small")));
    assert.ok(failed.includes(formatDateTime(1700300000000, locale)));
    assert.doesNotMatch(failed, /limit_too_small|SFTP|标记文件|哈希|ssh-ed25519/);
    assert.ok(render({ enabled: false, settings: null }).includes(t("version.offsite.empty")));
    assert.ok(render({ enabled: false }).includes(t("version.offsite.disabled")));
    const corrupt = render({ enabled: false, reason: "settings_unreadable", settings: null });
    assert.ok(corrupt.includes(t("version.offsite.error.settings_unreadable")));
    assert.ok(!corrupt.includes(t("version.offsite.empty")));
    const keys = renderToStaticMarkup(<DatabaseBackupStatus data={local} locale={locale} t={t} />);
    assert.ok(keys.includes(t("version.offsite.risk")) && keys.includes("secret-key"));
    assert.ok(!keys.includes(t("version.backup.risk")));
  });
}
