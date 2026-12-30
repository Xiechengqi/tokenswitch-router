import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { interpolate, messages, type MessageKey, type MessageValues } from "@/lib/i18n-all";
import type { DatabaseBackup } from "@/lib/types";
import { formatDateTime } from "@/lib/utils";
import { backupState, DatabaseBackupStatus } from "./database-backup";
import { rollbackStatus } from "./rollback-status";

const directory = "/data/" + "x".repeat(500) + "/backups";
const file = { at: 1798309380, bytes: 21 * 1024 ** 2, path: directory + "/backup.db.zst" };
const data: DatabaseBackup = {
  directory, turso: false, running: false, failure: null,
  files: [{ ...file, kind: "daily" }, { ...file, kind: "before-migration" }],
  keyFiles: ["market-payment-master-key", "token-market-master-key", "request-moderation-master-key"],
};

test("hidden on older Routers, polls only while running locally", () => {
  assert.equal(backupState().visible, false);
  assert.equal(backupState({} as DatabaseBackup).visible, false);
  assert.equal(backupState(data).poll, false);
  assert.equal(backupState({ ...data, running: true }).poll, true);
  assert.equal(backupState({ ...data, turso: true }).local, false);
  assert.equal(backupState({ ...data, files: data.files.slice(0, 1) }).hasUpgrade, false);
  assert.equal(backupState({ ...data, files: [{ ...file, kind: "manual" }] }).hasUpgrade, false);
});

for (const locale of ["zh-CN", "en"] as const) {
  const zh = locale === "zh-CN";
  const t = (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
  const render = (value: DatabaseBackup) => renderToStaticMarkup(<DatabaseBackupStatus data={value} locale={locale} t={t} />);
  test(`backup summary, paths, keys, errors and Turso in ${locale}`, () => {
    const [visible, details] = render(data).split("<details>");
    assert.match(visible, /wrap-anywhere/);
    assert.match(visible, zh ? /每日.*21 MB.*共 2 份.*机器坏了会一起丢/ : /Daily.*21 MB.*2 total.*same machine/);
    assert.ok(visible.includes(formatDateTime(file.at * 1000, locale)));
    assert.ok(!visible.includes(directory) && details.includes(file.path));
    assert.match(details, /wrap-anywhere/);
    assert.match(details, zh ? /升级前/ : /Pre-upgrade/);
    for (const key of data.keyFiles) assert.ok(details.includes(key));
    for (const reason of ["no_space", "write_failed", "check_failed", "other"] as const) {
      const content = render({ ...data, failure: { kind: "before-migration", at: file.at, reason } });
      assert.ok(content.includes(t(`version.backup.${reason}`)));
      assert.match(content, zh ? /的升级前备份失败/ : /Pre-upgrade backup failed at/);
      assert.doesNotMatch(content, /before-migration|迁移|WAL|快照/);
    }
    const manual = render({ ...data, files: [{ ...file, kind: "manual" }], failure: { kind: "manual", at: file.at, reason: "no_space" } });
    assert.match(manual, zh ? /手动 · .*的手动备份失败/ : /Manual · .*Manual backup failed/);
    assert.match(render({ ...data, files: [] }), zh ? /还没有备份/ : /No backups yet/);
    const remote = render({ ...data, turso: true });
    assert.match(remote, /Turso/);
    assert.doesNotMatch(remote, /<details>|master-key/);
  });

  test(`restore advice requires both a blocked rollback and an upgrade backup in ${locale}`, () => {
    const view = (hasUpgrade: boolean, state: "ready" | "incompatible") =>
      renderToStaticMarkup(rollbackStatus({ rollback: { state }, rollbackPath: "" }, "", { locale, t }, hasUpgrade).content);
    assert.match(view(backupState(data).hasUpgrade, "incompatible"), /runbook-database-backup.md/);
    assert.doesNotMatch(view(false, "incompatible") + view(true, "ready"), /runbook-database-backup.md/);
  });
}
