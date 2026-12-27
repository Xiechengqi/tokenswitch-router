"use client";
/* The seller's half of custom-source review: ask once, see the open or
 * declined state, withdraw while it is open. Approval still belongs to the
 * owner's settings draft; this component never makes a Share sellable. */
import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { api, date, Dialog, field, muted, useAction, useWords, type Supply } from "./common";

const REASONS = ["verification_required", "verification_expired", "verification_revoked"];
const day = (ms: number) => new Date(ms).toLocaleDateString(undefined, { month: "numeric", day: "numeric" });

export function SourceReview({ s, suggestions, done }: { s: Supply; suggestions: string[]; done: () => void }) {
  const w = useWords();
  const [asking, setAsking] = React.useState(false);
  const action = useAction();
  if (!REASONS.includes(s.reason)) return null;
  const review = s.review;
  const open = review?.state === "open";
  const declined = review?.state === "declined";
  const retry = declined && typeof review.retryMs === "number" && review.retryMs > (s.serverNowMs ?? Date.now());
  const withdraw = () =>
    action.run(async () => {
      await api("me/supply/" + encodeURIComponent(s.shareId) + "/review", "DELETE");
      done();
    });
  return (
    <span className="mt-1 flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-xs text-slate-600">
      {open ? (
        <>
          <span>
            {w("已于 ", "Asked on ")}
            {day(review.createdMs)}
            {w(" 申请核验，结果会通知你", " for review; you will be told the result")}
          </span>
          <button
            type="button"
            disabled={action.busy}
            onClick={withdraw}
            className="rounded px-1 font-medium text-slate-700 underline-offset-4 hover:text-slate-900 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring disabled:opacity-50"
          >
            {w("撤回", "Withdraw")}
          </button>
        </>
      ) : (
        <>
          {declined ? (
            <span className="basis-full text-amber-800">
              {w("未通过：", "Declined: ")}
              {review.reason}
              {retry ? w(" · 可在 ", " · Ask again after ") + date(review.retryMs!) + w(" 后重新申请", "") : null}
            </span>
          ) : null}
          {!retry ? (
            <Button size="sm" className="h-9" variant="outline" onPress={() => setAsking(true)}>
              {w("申请核验", "Ask for review")}
            </Button>
          ) : null}
        </>
      )}
      {action.error ? <span className="basis-full text-rose-800">{action.error}</span> : null}
      {asking ? (
        <AskDialog
          s={s}
          suggestions={suggestions}
          close={() => setAsking(false)}
          done={() => {
            setAsking(false);
            done();
          }}
        />
      ) : null}
    </span>
  );
}

function AskDialog({
  s,
  suggestions,
  close,
  done,
}: {
  s: Supply;
  suggestions: string[];
  close: () => void;
  done: () => void;
}) {
  const w = useWords();
  const { busy, error, run } = useAction();
  const fixed = s.customModels ?? [];
  const [typed, setTyped] = React.useState(fixed.join(", "));
  const [note, setNote] = React.useState("");
  const id = React.useId();
  const models = [...new Set(typed.split(/[\s,]+/).map((m) => m.trim()).filter(Boolean))];
  const valid = models.length > 0 && models.length <= 20 && note.length <= 300;
  const submit = () =>
    run(async () => {
      await api("me/supply/" + encodeURIComponent(s.shareId) + "/review", "POST", { models, note: note.trim() });
      done();
    });
  return (
    <Dialog
      title={w("申请核验", "Ask for review")}
      subtitle={s.subdomain}
      dirty={!!note.trim() || typed !== fixed.join(", ")}
      close={() => {
        if (!busy) close();
      }}
      footer={
        <Button className="h-11" variant="primary" isDisabled={busy || !valid} onPress={submit}>
          {w("提交申请", "Submit request")}
        </Button>
      }
    >
      {error ? <Alert status="danger">{error}</Alert> : null}
      <div className="grid gap-1">
        <label className={muted} htmlFor={id + "-models"}>
          {w("申请核验的模型", "Models to review")}
        </label>
        <input
          id={id + "-models"}
          className={field}
          value={typed}
          readOnly={fixed.length === 1}
          list={id + "-model-list"}
          placeholder={w("模型名，多个用逗号分开", "Model names, separated by commas")}
          onChange={(e) => setTyped(e.target.value)}
        />
        <datalist id={id + "-model-list"}>
          {suggestions.map((m) => (
            <option value={m} key={m} />
          ))}
        </datalist>
        <p className={muted}>
          {fixed.length
            ? w("已按当前固定上游预选。", "Preselected from the fixed upstream.")
            : w("可填写本站商品名，1-20 个。", "Enter 1-20 site product names.")}
        </p>
      </div>
      <div className="grid gap-1">
        <label className={muted} htmlFor={id + "-note"}>
          {w("说明来源（可选）", "Source note (optional)")}
        </label>
        <textarea
          id={id + "-note"}
          className={field + " min-h-24 resize-y py-2"}
          maxLength={300}
          value={note}
          onChange={(e) => setNote(e.target.value)}
        />
        <p className={muted}>
          {w(
            "写明上游是谁、怎么证明模型是真的。不要填 API Key。",
            "Say who the upstream is and how the model can be checked. Never enter an API key.",
          )}
        </p>
      </div>
    </Dialog>
  );
}
