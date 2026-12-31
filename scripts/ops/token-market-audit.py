#!/usr/bin/env python3
"""Offline, read-only Token Market reconciliation. Use a consistent SQLite backup."""
import argparse
from collections import Counter, defaultdict
from datetime import datetime
from functools import lru_cache
import json
from pathlib import Path
import sqlite3
import time
from zoneinfo import ZoneInfo, ZoneInfoNotFoundError


@lru_cache(maxsize=256)
def weekly_minutes(raw):
    plan = json.loads(raw)
    zone = ZoneInfo(plan["timeZone"])
    minutes = bytearray(7 * 1440)
    for rule in plan["rules"]:
        start, end = rule["startMinute"], rule["endMinute"]
        if not (0 <= start < 1440 and 0 <= end <= 1440 and start != end):
            raise ValueError("invalid rule")
        for day in rule["days"]:
            if not 1 <= day <= 7:
                raise ValueError("invalid day")
            for offset in range(start, end + (1440 if end < start else 0)):
                pos = ((day - 1) * 1440 + offset) % len(minutes)
                if minutes[pos]:
                    raise ValueError("overlap")
                minutes[pos] = 1
    return zone, minutes, all(minutes)


def valid_window(raw, permit, start, end):
    """Re-evaluate the actual permit independently of the Router's saved bounds."""
    try:
        plan = json.loads(raw)
        if plan["mode"] == "always":
            return start is None
        if plan["mode"] == "once":
            return start == (plan["startMs"] or None) and end is not None and end <= plan["endMs"]
        if plan["mode"] != "weekly":
            return False
        zone, minutes, continuous = weekly_minutes(raw)
        if continuous:
            return start is None

        def allowed(ms):
            t = datetime.fromtimestamp(ms // 1000, zone)
            return minutes[t.weekday() * 1440 + t.hour * 60 + t.minute]

        return (start is not None and end is not None and allowed(permit)
                and allowed(start) and not allowed(start - 1) and allowed(end - 1))
    except (ValueError, KeyError, TypeError, OverflowError, OSError, ZoneInfoNotFoundError):
        return False


def price(terms, usage, carry, searches=0):
    """Derive wallet units directly from rates expressed in pico-dollars."""
    catalog = terms["price"]
    fresh, out, read, short, hour, unknown = (usage[name] for name in
        ("freshInput", "output", "cacheRead", "cacheWrite5m", "cacheWrite1h", "cacheWriteUnknown"))
    if min(fresh, out, read, short, hour, unknown) < 0:
        raise ValueError("negative tokens")
    context = fresh if catalog["contextInputBasis"] == "freshInput" else fresh + read + short + hour + unknown
    threshold = catalog.get("longContextThreshold")
    long = threshold is not None and (context > threshold or (catalog["longContextInclusive"] and context == threshold))
    rate = catalog["rates"][terms["tier"] + ("/long" if long else "/base")]
    subtotal = sum(count * int(rate[field]) for count, field in (
        (fresh, "input"), (out, "output"), (read, "cacheRead"), (short, "cacheWrite5m"), (hour, "cacheWrite1h")
    ) if count)
    if unknown:
        names = {"fiveMinutesOnly": ["cacheWrite5m"], "oneHourOnly": ["cacheWrite1h"],
                 "both": ["cacheWrite5m", "cacheWrite1h"]}[rate["cacheWritePolicy"]]
        subtotal += unknown * max(int(rate[name]) for name in names)
    if searches:
        subtotal += searches * int(catalog["resources"]["tool.web_search"])
    # 8,640,000 wallet units per dollar. The database keeps carry in
    # reduced numerator units, dividing numerator and denominator by 320,000.
    numerator = subtotal * terms["coefficientPpm"] * 8_640_000 + carry * 320_000
    units, left = divmod(numerator, 10**18)
    return units, left // 320_000


def audit(c, now):
    c.row_factory = sqlite3.Row
    scalar = lambda query: c.execute(query).fetchone()[0]
    version = scalar("SELECT max(version) FROM schema_migrations")
    if not version or version < 180:
        raise ValueError("requires migration 180 or later")
    modern = version >= 186
    failures = Counter()
    counters = Counter()
    groups = defaultdict(Counter)
    observations = defaultdict(list)
    buyer_carry, seller_carry = Counter(), Counter()
    failures["walletEvidence"] = scalar("""SELECT count(*) FROM token_market_orders o
        WHERE NOT EXISTS(SELECT 1 FROM token_market_verified_orders v WHERE v.id=o.id)""")
    failures["negativeWallet"] = scalar("""SELECT count(*) FROM market_wallet_accounts
        WHERE posted_units < held_units OR held_units<0""")
    failures["unbalancedJournal"] = scalar("""SELECT count(*) FROM (
        SELECT j.id FROM market_journal_transactions j LEFT JOIN market_journal_postings p ON p.journal_id=j.id
        WHERE j.source_kind='token_order' GROUP BY j.id HAVING sum(p.signed_units) IS NOT 0)""")
    failures["orphanJournal"] = scalar("""SELECT count(*) FROM market_journal_transactions j
        WHERE j.source_kind='token_order' AND NOT EXISTS (SELECT 1 FROM token_market_orders WHERE id=j.source_id)""")
    ordinary = "o.trial_value_units IS NULL" if version >= 235 else "1"
    if version >= 235:
        failures["trialMoney"] = scalar("""SELECT count(*) FROM token_market_orders o
            WHERE o.trial_value_units IS NOT NULL AND (o.due_units<>0 OR o.paid_units<>0 OR o.fee_units<>0
            OR o.payout IS NOT NULL OR o.unlock_ms IS NOT NULL OR o.paid_out_ms IS NOT NULL
            OR o.search_count<>0 OR o.search_state=3 OR o.buyer IS o.seller OR o.reference_id IS NOT NULL
            OR NOT EXISTS(SELECT 1 FROM token_market_contracts t WHERE t.order_id=o.id AND t.version=2)
            OR NOT EXISTS(SELECT 1 FROM market_wallet_holds h WHERE h.id=o.hold_id AND h.user_id=o.buyer
              AND h.source_kind='token_order' AND h.source_id=o.id AND h.purpose='trial'
              AND h.amount_units=1 AND h.status='released' AND h.remaining_units=0)
            OR EXISTS(SELECT 1 FROM token_market_claims k WHERE k.order_id=o.id))""")
    failures["movementCount"] = scalar(f"""SELECT count(*) FROM (
        SELECT o.id FROM token_market_orders o LEFT JOIN market_journal_transactions j
        ON j.source_kind='token_order' AND j.source_id=o.id
        GROUP BY o.id HAVING count(*) FILTER(WHERE action='reserve:generation') <> ({ordinary})
            OR (NOT ({ordinary}) AND count(j.id)>0)
            OR count(*) FILTER(WHERE action='capture') <> (o.paid_units>0)
            OR count(*) FILTER(WHERE action='supplement') <> (o.paid_units>864000)
            OR count(*) FILTER(WHERE action='refund') <> (o.payout IS 'refunded')
            OR count(*) FILTER(WHERE action='credit') <> (o.payout IS 'credited' AND o.paid_units>o.fee_units)
            OR count(*) FILTER(WHERE action='commission') <> (o.payout IS 'credited' AND o.fee_units>0))""")
    failures["duplicateOrMissingSettlement"] = scalar("""SELECT count(*) FROM (
        SELECT o.id FROM token_market_orders o LEFT JOIN token_market_audit a ON a.subject=o.id AND a.action='settle'
        GROUP BY o.id HAVING count(a.seq)<>(o.settlement_seq IS NOT NULL))""")
    failures["unclosedFinalClaim"] = scalar("""SELECT count(*) FROM token_market_claims k
        JOIN token_market_orders o ON o.id=k.order_id WHERE k.resolved_ms IS NULL AND o.payout IN ('refunded','credited')""")
    failures["dailyDrift"] = sum(scalar(f"SELECT count(*) FROM (SELECT * FROM {a} EXCEPT SELECT * FROM {b})")
        for a, b in [("token_market_daily", "token_market_daily_rebuilt"), ("token_market_daily_rebuilt", "token_market_daily")])
    counters["openClaims"] = scalar("SELECT count(*) FROM token_market_claims WHERE resolved_ms IS NULL")
    if version >= 187:
        c.create_function("valid_window", 4, valid_window, deterministic=True)
        # Compare permits with the historical revision in force at issue.
        # A stream finishing later is expected. Pre-migration attempts have
        # no schedule_revision and no contemporaneous schedule.
        failures["schedulePermit"] = scalar("""SELECT count(*) FROM token_market_attempts a
            JOIN token_market_orders o ON o.id=a.order_id
            LEFT JOIN token_market_schedule_versions v ON v.share_id=a.share_id AND v.revision=a.schedule_revision
            WHERE a.permit_ms IS NOT NULL AND (
              (a.schedule_revision IS NULL AND (a.order_deadline_ms IS NOT NULL OR a.permit_deadline_ms IS NOT NULL
                 OR a.window_start_ms IS NOT NULL OR a.window_end_ms IS NOT NULL))
              OR a.schedule_revision<0
              OR (a.schedule_revision IS NOT NULL AND (a.order_deadline_ms IS NULL OR a.permit_deadline_ms IS NOT min(a.order_deadline_ms,coalesce(a.window_end_ms,a.order_deadline_ms),
                  coalesce(json_extract(a.binding,'$.admission.validUntil'),a.order_deadline_ms))
                OR a.permit_ms>=a.permit_deadline_ms OR a.permit_ms<a.window_start_ms))
              OR (a.schedule_revision>0 AND (v.applied_ms IS NULL OR a.permit_ms<v.applied_ms
                OR a.permit_ms>v.superseded_ms OR a.permit_ms>v.retired_ms
                OR v.seller IS NOT a.seller OR v.pool IS NOT a.pool
                OR v.installation IS NOT json_extract(a.binding,'$.installation')
                OR v.market IS NOT json_extract(a.binding,'$.email')
                OR v.rule_version!=1 OR NOT valid_window(v.plan_json,a.permit_ms,a.window_start_ms,a.window_end_ms)))
              OR (coalesce(a.schedule_revision,0)=0 AND EXISTS(
                SELECT 1 FROM token_market_schedule_versions known WHERE known.share_id=a.share_id
                AND known.created_ms<a.permit_ms AND (known.retired_ms IS NULL OR known.retired_ms>a.permit_ms)))
            )""")
        failures["scheduleRefusal"] = scalar("""SELECT count(*) FROM token_market_attempts a
            JOIN token_market_orders o ON o.id=a.order_id
            WHERE a.result IN ('schedule_changed','schedule_closed','clock_skew','supply_changed')
            AND (a.dispatched_ms IS NOT NULL OR a.output_ms IS NOT NULL OR a.effect IS NOT 'neutral'
              OR (a.id=o.attempt_id AND (o.paid_units>0 OR o.fee_units>0 OR o.payout='credited')))""")
        counters["scheduleRefusals"] = scalar("""SELECT count(*) FROM token_market_attempts
            WHERE result IN ('schedule_changed','schedule_closed','clock_skew')""")
        counters["unconfirmedSchedules"] = scalar("""SELECT count(*) FROM token_market_schedule_versions
            WHERE applied_ms IS NULL AND superseded_ms IS NULL AND retired_ms IS NULL""")
    if version >= 188:
        # Use the two historical scope snapshots, not today's Key or Share.
        # Retirements in the same millisecond can follow a valid permission.
        failures["sourcePermit"] = scalar("""WITH issued AS (
           SELECT a.*,json_extract(a.binding,'$.admission') AS proof,
             coalesce(json_extract(a.binding,'$.admission.supplier'),json_extract(a.binding,'$.providerType')) AS source
             FROM token_market_attempts a WHERE a.permit_ms IS NOT NULL
        ) SELECT count(*) FROM issued a
           JOIN token_market_orders o ON o.id=a.order_id
           LEFT JOIN token_market_verifications v ON v.id=json_extract(a.proof,'$.verification')
           LEFT JOIN token_market_attempts first ON first.order_id=a.order_id AND first.position=1
           WHERE (a.admission_version IS NULL AND (a.permit_source IS NOT NULL OR a.proof IS NOT NULL
                OR a.started_ms>(SELECT started_ms FROM token_market_source_epoch)))
             OR (a.admission_version IS NOT NULL AND (
                a.admission_version<>1 OR a.source IS NULL OR a.permit_source IS NULL
                OR a.model IS NOT o.model OR a.model IS NOT json_extract(a.permit_source,'$.model')
                OR a.source IS NOT json_extract(a.permit_source,'$.supplier')
                OR a.share_id IS NOT json_extract(a.permit_source,'$.share')
                OR a.pool IS NOT json_extract(a.permit_source,'$.pool')
                OR a.seller IS NOT json_extract(a.permit_source,'$.seller')
                OR json_extract(a.binding,'$.providerType') IS NOT json_extract(a.permit_source,'$.providerType')
                OR json_extract(a.binding,'$.installation') IS NOT json_extract(a.permit_source,'$.installation')
                OR json_extract(a.binding,'$.grantRevision') IS NOT json_extract(a.permit_source,'$.grantRevision')
                OR (a.id=o.attempt_id AND (a.source IS NOT o.supplier OR a.share_id IS NOT o.share_id OR a.seller IS NOT o.seller))
                OR NOT EXISTS (SELECT 1 FROM json_each(first.initial_sources) WHERE value=a.source)
                OR NOT EXISTS (SELECT 1 FROM json_each(a.permit_source,'$.allowed') WHERE value=a.source)
                OR (a.proof IS NULL AND a.source NOT IN ('codex_oauth','openrouter','grok_oauth'))
                OR (a.proof IS NOT NULL AND (coalesce(length(json_extract(a.proof,'$.binding')),0)<>64
                  OR coalesce(length(json_extract(a.proof,'$.consent')),0)<>64
                  OR json_extract(a.proof,'$.consent') IS NOT json_extract(a.permit_source,'$.consent')
                  OR json_extract(a.proof,'$.binding') IS NOT json_extract(a.permit_source,'$.binding')
                  OR (a.source<>'router_verified' AND (json_extract(a.proof,'$.verification') IS NOT NULL
                     OR json_extract(a.proof,'$.validUntil') IS NOT NULL
                     OR (json_extract(a.binding,'$.api') IS NULL
                     AND json_extract(a.permit_source,'$.profile') IS NOT CASE a.source
                       WHEN 'codex' THEN 'codex.openai_api_key' WHEN 'codex_oauth' THEN 'codex.openai_oauth'
                       ELSE 'codex.'||a.source END)))))
                OR (a.source='router_verified' AND (v.id IS NULL OR v.share_id IS NOT a.share_id
                  OR v.installation IS NOT json_extract(a.binding,'$.installation')
                  OR v.market IS NOT json_extract(a.binding,'$.email')
                  OR (json_extract(a.binding,'$.api') IS NULL AND
                     (v.binding IS NOT json_extract(a.proof,'$.binding') OR v.consent IS NOT json_extract(a.proof,'$.consent')))
                  OR v.expires_ms IS NOT json_extract(a.proof,'$.validUntil')
                  OR a.permit_ms<v.created_ms OR a.permit_ms>=v.expires_ms OR a.permit_ms>v.retired_ms
                  OR NOT EXISTS(SELECT 1 FROM json_each(v.models) WHERE value=a.model)))
             ))""")
        counters["sourcePermits"] = scalar("SELECT count(*) FROM token_market_attempts WHERE admission_version=1 AND permit_ms IS NOT NULL")
    if version >= 189:
        # Old contracts contain no api in the immutable attempt. New ones
        # require the seller's applied listing, including after withdrawal.
        # The optional execution declaration and receipt rule are part
        # of the permit. Never consult today's provider catalog for past sales.
        failures["executionPermit"] = scalar("""SELECT count(*) FROM token_market_attempts a
            JOIN token_market_orders o ON o.id=a.order_id
            LEFT JOIN token_market_contracts t ON t.order_id=o.id
            WHERE a.permit_ms IS NOT NULL AND (
              (json_type(a.permit_source,'$.execution') NOT IN ('null') AND (
               json_type(a.permit_source,'$.execution.revision') IS NOT 'integer'
               OR json_extract(a.permit_source,'$.execution.revision')<=0
               OR json_type(a.permit_source,'$.execution.apis') IS NOT 'array'
               OR NOT EXISTS(SELECT 1 FROM json_each(a.permit_source,'$.execution.apis') WHERE value=o.api)))
              OR (json_extract(a.permit_source,'$.requireReceipt')=1 AND (
                json_type(a.permit_source,'$.execution') IS NOT 'object' OR t.version IS NOT 2))
            )""")
        failures["executionReceipt"] = scalar("""SELECT count(*) FROM token_market_attempts a
            JOIN token_market_orders o ON o.attempt_id=a.id
            JOIN token_market_contracts t ON t.order_id=o.id
            WHERE o.status='success' AND json_extract(a.permit_source,'$.requireReceipt')=1
              AND (coalesce(json_extract(t.decision_json,'$.source'),'') NOT IN ('client','both')
               OR a.usage_revision IS NULL OR a.usage_revision IS NOT json_extract(t.decision_json,'$.revision')
               OR (SELECT count(*) FROM token_market_evidence e
                   WHERE e.attempt=a.id AND e.source='client' AND e.revision>=a.usage_revision
                   AND e.observed_ms<json_extract(t.decision_json,'$.cutoffMs'))<>1
               OR NOT EXISTS(SELECT 1 FROM token_market_evidence e
                   WHERE e.attempt=a.id AND e.source='client' AND e.revision=a.usage_revision
                   AND e.observed_ms<json_extract(t.decision_json,'$.cutoffMs')
                   AND json_extract(e.facts,'$.state')='observed'
                   AND json_type(e.facts,'$.tokens')='object'))""")
        failures["listingPermit"] = scalar("""WITH issued AS (
            SELECT a.*,json_extract(a.binding,'$.api') AS api,
              json_extract(a.permit_source,'$.supplier') AS supplier,
              json_extract(a.permit_source,'$.binding') AS fingerprint
            FROM token_market_attempts a WHERE a.permit_ms IS NOT NULL
        ) SELECT count(*) FROM issued a
          JOIN token_market_orders o ON o.id=a.order_id
          LEFT JOIN token_market_listings l ON l.operation=json_extract(a.permit_source,'$.listing')
          LEFT JOIN token_market_verifications v ON v.id=json_extract(a.binding,'$.admission.verification')
          WHERE (a.api IS NOT NULL OR o.api<>'responses' OR json_extract(a.permit_source,'$.api') IS NOT NULL) AND (
            a.api IS NOT o.api OR a.api IS NOT json_extract(a.permit_source,'$.api')
            OR a.admission_version IS NOT 1 OR json_extract(a.binding,'$.admission') IS NULL
            OR json_extract(a.binding,'$.app') IS NOT CASE a.api WHEN 'gemini' THEN 'gemini'
              WHEN 'messages' THEN 'claude' ELSE 'codex' END
            OR coalesce(json_extract(a.permit_source,'$.profile'),'') NOT GLOB json_extract(a.binding,'$.app')||'.?*'
            OR l.operation IS NULL OR l.applied_ms IS NULL OR l.applied_ms>a.permit_ms OR l.retired_ms<a.permit_ms
            OR l.share_id IS NOT a.share_id OR l.installation IS NOT json_extract(a.binding,'$.installation')
            OR l.market IS NOT json_extract(a.binding,'$.email') OR l.pool IS NOT a.pool OR l.seller IS NOT a.seller
            OR l.grant_revision IS NOT json_extract(a.binding,'$.grantRevision')
            OR l.consent IS NULL OR l.consent IS NOT json_extract(a.binding,'$.admission.consent')
            OR l.expires_ms<=a.permit_ms
            OR NOT EXISTS(SELECT 1 FROM json_each(coalesce(json_extract(l.scope,'$.targets'),l.scope)) t
              WHERE json_extract(t.value,'$.api')=a.api AND json_extract(t.value,'$.supplier')=a.supplier
                AND json_extract(t.value,'$.binding')=a.fingerprint
                AND (json_extract(t.value,'$.model')=a.model OR json_extract(t.value,'$.follow')=1))
            OR (a.supplier='router_verified' AND (v.owner IS NOT l.owner OR v.consent IS NOT NULL
              OR NOT EXISTS(SELECT 1 FROM json_each(v.apis) WHERE value=a.api)
              OR NOT EXISTS(SELECT 1 FROM json_each(CASE WHEN json_valid(v.binding) THEN v.binding ELSE '{}' END)
                WHERE key=a.api AND value=a.fingerprint)))
          )""")
    if modern:
        failures["unexplainedRestriction"] = scalar("""SELECT count(*) FROM token_market_orders o
           WHERE coalesce(o.payout='disputed',0) <> EXISTS(SELECT 1 FROM token_market_restrictions r
           WHERE r.order_id=o.id AND r.released_ms IS NULL)""")
        # Only contracts issued by a Router that records permits can be
        # checked. Timestamps alone cannot order events in the same millisecond.
        failures["missingPermit"] = scalar("""SELECT count(*) FROM token_market_attempts a
            JOIN token_market_contracts t ON t.order_id=a.order_id
            WHERE a.dispatched_ms IS NOT NULL AND a.permit_ms IS NULL""")
        failures["unsafeReplacement"] = scalar("""SELECT count(*) FROM token_market_attempts a
            JOIN token_market_contracts t ON t.order_id=a.order_id
            LEFT JOIN token_market_attempts prior ON prior.order_id=a.order_id AND prior.position=a.position-1
            WHERE a.position>1 AND (prior.retry_safe IS NOT 1 OR prior.dispatched_ms IS NOT NULL)""")
        failures["permitDuringStop"] = scalar("""SELECT count(DISTINCT a.id) FROM token_market_attempts a
            JOIN users u ON u.id=a.seller
            JOIN token_market_stops s ON s.owner=u.email_normalized AND s.share_id=a.share_id
              AND s.installation=json_extract(a.binding,'$.installation')
              AND s.market=json_extract(a.binding,'$.email')
              AND s.grant_revision=json_extract(a.binding,'$.grantRevision')
            WHERE a.permit_ms>s.stopped_ms AND (s.resumed_ms IS NULL OR a.permit_ms<s.resumed_ms)""")
        failures["unsupportedCharge"] = scalar(f"""SELECT count(*) FROM token_market_orders o
            JOIN token_market_contracts t ON t.order_id=o.id
            LEFT JOIN token_market_attempts a ON a.id=o.attempt_id AND a.order_id=o.id
            WHERE (o.paid_units>0 OR (NOT ({ordinary}) AND o.status IN ('success','buyer_cancelled'))) AND (a.dispatched_ms IS NULL OR a.model<>o.model OR a.seller<>o.seller
              OR a.share_id<>o.share_id OR (o.status='buyer_cancelled'
                AND (a.output_ms IS NULL OR o.cancel_ms IS NULL OR t.candidate_ms IS NOT NULL)))""")
        failures["unprotectedException"] = scalar("""SELECT count(*) FROM token_market_exceptions e
            JOIN token_market_orders o ON o.id=e.order_id
            WHERE e.closed_ms IS NULL AND o.payout IN ('pending','disputed') AND NOT EXISTS(
                SELECT 1 FROM token_market_restrictions r WHERE r.order_id=o.id AND r.kind='evidence'
                  AND r.released_ms IS NULL)""")
        failures["verifiedMismatch"] = scalar("SELECT count(*) FROM token_market_reviews WHERE valid=0")
        counters["openExceptions"] = scalar("SELECT count(*) FROM token_market_exceptions WHERE closed_ms IS NULL")
        counters["blocked"] = scalar("SELECT count(*) FROM token_market_reviews WHERE blocked IS NOT NULL")
        counters["unchecked"] = scalar("SELECT count(*) FROM token_market_reviews WHERE valid IS NULL AND check_seq>0")
        counters["pendingWithdrawal"] = scalar("""SELECT count(*) FROM token_market_stops
            WHERE resumed_ms IS NULL AND cleanup NOT IN ('removed','retired')""")
        counters["openFinanceCases"] = scalar("""SELECT count(*) FROM market_finance_reconciliation_cases
            WHERE status='open' AND code LIKE 'token_order_%'""")
        counters["oldestWithdrawalMs"] = max(0, now - (scalar("""SELECT min(stopped_ms) FROM token_market_stops
            WHERE resumed_ms IS NULL AND cleanup NOT IN ('removed','retired')""") or now))
        counters["oldestVerificationMs"] = max(0, now - (scalar("""SELECT min(o.settled_ms)
            FROM token_market_orders o JOIN token_market_reviews r ON r.order_id=o.id WHERE r.valid IS NULL AND r.check_seq>0""") or now))
        counters["overdueEvidence"] = c.execute("SELECT count(*) FROM token_market_contracts WHERE due_ms<=?", (now,)).fetchone()[0]
    extra = """t.version,t.delivered_ms,t.decision_json,t.stop_json,t.stop_limit,
        t.wait_ms,t.measured,t.output_estimate,
        (SELECT min(observed_ms) FROM token_market_evidence WHERE attempt=o.attempt_id AND source='client') AS receipt
        FROM token_market_orders o LEFT JOIN token_market_contracts t ON t.order_id=o.id""" if modern else (
        "NULL AS version,NULL AS delivered_ms,NULL AS decision_json,NULL AS stop_json FROM token_market_orders o")
    for row in c.execute("SELECT o.*," + extra + " ORDER BY o.settlement_seq"):
        counters["orders"] += 1
        group = (row["model"], row["supplier"] or "unassigned", row["version"] or "legacy")
        stats = groups[group]
        stats["orders"] += 1
        if row["settlement_seq"] is None:
            counters["inFlight"] += 1
            continue
        paid, due, fee = row["paid_units"], row["due_units"], row["fee_units"]
        stats["paidUnits"] += paid
        stats["shortfallUnits"] += due - paid
        stats["refundedUnits"] += paid if row["payout"] == "refunded" else 0
        stats["sellerNetUnits"] += (paid - fee) if row["payout"] != "refunded" else 0
        stats["creditedUnits"] += (paid - fee) if row["payout"] == "credited" else 0
        stats["pendingLiabilityUnits"] += paid if row["payout"] in ("pending", "disputed") else 0
        if (paid > 0 and row["unlock_ms"] is None) or row["settled_ms"] is None:
            failures["settlementTime"] += 1
        if row["payout"] == "pending" and row["unlock_ms"] is not None and row["unlock_ms"] <= now:
            counters["maturePending"] += 1
        if row["settled_ms"] is not None and row["delivered_ms"] is not None:
            observations[group, "settlementMs"].append(row["settled_ms"] - row["delivered_ms"])
            if row["receipt"] is not None:
                observations[group, "receiptRelativeToDeliveryMs"].append(row["receipt"] - row["delivered_ms"])
        if row["payout"] in ("credited", "refunded") and row["paid_out_ms"] is None:
            failures["payoutTime"] += 1
        elif row["payout"] == "credited" and row["unlock_ms"] is not None:
            delay = row["paid_out_ms"] - row["unlock_ms"]
            failures["earlyPayout"] += int(delay < 0)
            observations[group, "payoutDelayMs"].append(delay)
        try:
            terms = json.loads(row["terms_json"])
            trial = version >= 235 and row["trial_value_units"] is not None
            if trial:
                due = row["trial_value_units"]  # Replay the absorbed price, never a wallet debit.
                counters["trials"] += 1
            before = buyer_carry[row["buyer"]]
            after = before
            usage = json.loads(row["usage_json"] or "null")
            stop = json.loads(row["stop_json"] or "null")
            verdict = json.loads(row["decision_json"] or "{}")
            if verdict.get("shadow"):
                stats["shadowCount"] += 1
                delta = int(verdict["deltaUnits"])
                stats["shadowDeltaUnits"] += delta
                stats["shadowDifferences"] += int(bool(delta))
            if row["status"] == "success":
                searches = row["search_count"] if version >= 226 else 0
                amount, left = price(terms, usage, before, searches)
                failures["price"] += int(amount != due)
                after = left if not trial and paid == due else before
                if row["version"] == 2:
                    delivered = row["delivered_ms"]
                    # Output above the order limit is billed at that limit. Nothing else may differ.
                    billed = dict(verdict["usage"])
                    if billed["output"] <= 131_072:
                        billed["output"] = min(billed["output"], row["output_cap"])
                    failures["decision"] += int(
                        billed != usage or verdict.get("reason") != row["reason"]
                        or delivered is None or not
                        delivered + row["wait_ms"] <= verdict.get("cutoffMs", 0) <= delivered + 300000
                        or verdict.get("source") not in ("terminal", "client", "both"))
            elif row["status"] == "buyer_cancelled":
                estimate = price(terms, usage, 0)[0]
                historical = 0
                if row["reference_id"]:
                    historical = c.execute("SELECT paid_units FROM token_market_orders WHERE id=?",
                                           (row["reference_id"],)).fetchone()[0]
                if row["version"] is None:
                    expected = max(estimate, historical)
                else:
                    expected = min(estimate, row["stop_limit"])
                    if row["reference_id"]:
                        expected = min(expected, historical)
                    failures["stopLimit"] += int(not stop or due > row["stop_limit"] or due > 864000)
                    # Orders stopped under the earlier rule keep their reference.
                    basis = ("stop_reference" if row["reference_id"]
                             else "stop_measured" if row["measured"] else "stop_estimate")
                    if basis != "stop_measured":
                        failures["stopEstimate"] += int(usage != {
                            **{key: 0 for key in usage}, "freshInput": row["input_estimate"],
                            "output": min(row["output_estimate"], row["output_cap"])})
                    gross = historical if row["reference_id"] else estimate
                    failures["stopBasis"] += int(
                        not stop or stop["basis"] != basis or stop["tokens"] != usage
                        or not stop["executed"] or stop["gross"] != gross or stop["waived"] != gross - due
                        or stop.get("reference") != row["reference_id"] or stop["limit"] != row["stop_limit"]
                        or (basis == "stop_measured" and json.loads(row["measured"]) != usage))
                    if row["reference_id"]:
                        # Refunds and reviews can occur after acceptance. Use
                        # immutable contract and settlement facts only.
                        comparable = c.execute("""SELECT 1 FROM token_market_orders o
                            JOIN token_market_orders h ON h.id=o.reference_id
                            JOIN token_market_contracts v ON v.order_id=h.id AND v.version=2
                            WHERE o.id=? AND h.buyer=o.buyer AND h.key_id=o.key_id
                            AND h.supplier=o.supplier AND h.model=o.model AND h.reason='completed'
                            AND h.status='success' AND h.buyer<>h.seller AND h.paid_units=h.due_units
                            AND h.paid_units>0 AND h.settlement_seq<o.settlement_seq
                            AND h.settled_ms BETWEEN o.cancel_ms-604800000 AND o.cancel_ms
                            AND json_extract(h.terms_json,'$.coefficientPpm','$.tier','$.priceKey','$.price')
                              = json_extract(o.terms_json,'$.coefficientPpm','$.tier','$.priceKey','$.price')
                        """, (row["id"],)).fetchone()
                        failures["stopReference"] += int(not comparable)
                failures["stopPrice"] += int(expected != due)
            else:
                failures["incompleteCharged"] += int(due != 0)
            if stop:
                stats["paidStops" if paid else "freeStops"] += 1
                stats["waivedUnits"] += stop["waived"]
            if row["reason"] in ("downstream_closed", "downstream_stalled"):
                stats["passiveCloses"] += 1
            if row["reason"] in ("missing_usage", "conflicting_receipt", "usage_out_of_range"):
                stats[row["reason"]] += 1
            failures["buyerCarry"] += int((row["remainder_before"], row["remainder_after"]) != (before, after))
            buyer_carry[row["buyer"]] = after
            seller = (row["seller"], terms["commissionBps"])
            prior = seller_carry[seller] if paid else 0
            commission, remainder = divmod(paid * terms["commissionBps"] + prior, 10_000)
            failures["commission"] += int((fee, row["fee_before"], row["fee_after"]) != (commission, prior, remainder))
            if paid:
                seller_carry[seller] = remainder
        except (TypeError, ValueError, KeyError, IndexError, ArithmeticError, AttributeError):
            failures["unreadableEvidence"] += 1

    # Also compare the running balances used by the next settlement. A
    # complete historical chain can coexist with a corrupted current carry.
    expected_carry = dict(buyer_carry)
    expected_carry.update({f"fee/{seller}/{bps}": value for (seller, bps), value in seller_carry.items()})
    saved_carry = dict(c.execute("SELECT subject,numerator FROM token_market_carry"))
    failures["currentCarry"] = sum(expected_carry.get(k, 0) != saved_carry.get(k, 0)
                                   for k in expected_carry.keys() | saved_carry.keys())

    def describe(key, stats):
        result = dict(model=key[0], supplier=key[1], usageVersion=key[2], **stats)
        for metric in ("settlementMs", "receiptRelativeToDeliveryMs", "payoutDelayMs"):
            values = sorted(observations[key, metric])
            if values:
                result[metric] = {"samples": len(values), **{
                    f"p{p}": values[(len(values)*p - 1)//100] for p in (50, 95, 99)}}
        return result
    return {"migration": version, "passed": not any(failures.values()), "failures": failures,
            "counts": counters, "groups": [describe(k, v) for k, v in groups.items()]}


def admission_inventory(c, domain, now):
    """Count confirmed scopes from v189 on, or compare v187 and v188 snapshots.

    Count only fixed-model bindings. No attempt to reconstruct routing, live
    catalogs, schedule windows, health or seller eligibility from a backup.
    """
    version = c.execute("SELECT max(version) FROM schema_migrations").fetchone()[0]
    if version < 187:
        raise ValueError("admission inventory requires migration 187 or later")
    if not domain or any(x in domain for x in "@:/?# ") or not domain.rstrip("."):
        raise ValueError("use only the canonical Router domain")
    market = "token@" + domain.lower().rstrip(".")
    if version >= 189:
        # Listing scope is evidence of seller intent only. It says nothing
        # about live rules, availability or the current number of buyers.
        rows = c.execute("""SELECT json_extract(t.value,'$.supplier'),json_extract(t.value,'$.model'),
                json_extract(t.value,'$.api'),count(DISTINCT l.share_id),count(DISTINCT l.pool)
            FROM token_market_listings l, json_each(coalesce(json_extract(l.scope,'$.targets'),l.scope)) t
            WHERE l.market=? AND l.applied_ms IS NOT NULL AND l.retired_ms IS NULL
              AND l.consent IS NOT NULL AND (l.expires_ms IS NULL OR l.expires_ms>?)
            GROUP BY 1,2,3 ORDER BY 1,2,3""", (market, now))
        return {"snapshotOnly": True, "listedTargets": [
            {"supplier": supplier, "model": model, "api": api, "shares": shares, "independentPools": pools}
            for supplier, model, api, shares, pools in rows]}
    boundary = (c.execute("SELECT started_ms FROM token_market_source_epoch").fetchone()[0]
                if version >= 188 else now)
    products = {model for model, sources in c.execute(
        "SELECT model,sources_json FROM token_market_products WHERE enabled=1")
        if "codex" in json.loads(sources)}
    previous = dict(c.execute("""SELECT model,max(pools+busy) FROM token_market_availability
        WHERE supplier='codex' AND minute>=? AND minute<? GROUP BY model""",
        (boundary // 60000 - 1440, boundary // 60000)))
    stats = defaultdict(Counter)
    pools = defaultdict(set)
    totals = Counter()
    source = "s.market_source_json" if version >= 188 else "NULL"
    rows = c.execute(f"""SELECT s.user_grants_json,s.bindings_json,s.app_providers_json,
            s.capacity_pool_id,{source} FROM shares s
            JOIN installations i ON s.installation_id=i.id
            WHERE i.lifecycle='active' AND i.client_activated_at IS NOT NULL AND s.enabled_codex=1
            AND s.share_access_policy_version>=16 AND NOT EXISTS (
              SELECT 1 FROM token_market_stops z WHERE z.share_id=s.share_id AND z.market=?
              AND z.owner=s.owner_email AND z.installation=s.installation_id AND z.resumed_ms IS NULL)""", (market,))
    for grants, bindings, providers, pool, signed in rows:
        g = json.loads(grants or "{}").get(market) or {}
        if not (g.get("email") == market and g.get("role") == "token_market"
                and g.get("manager") == "manual" and g.get("active") is True):
            continue
        end = (g.get("policy") or {}).get("expiresAt")
        if end is not None and end <= now:
            totals["expired"] += 1
            continue
        pid = json.loads(bindings or "{}").get("codex")
        bound = [p for p in json.loads(providers or "{}").get("codex", []) if pid and p.get("id") == pid]
        if len(bound) != 1:
            totals["unresolved"] += 1
            continue
        p = bound[0]
        if p.get("providerType") != "codex":
            continue
        totals["mixedTypeGrants"] += 1
        model = (p.get("modelPolicy") or {}).get("upstreamModel")
        if not model:
            totals["checkPassthroughOrUnknown"] += 1
            continue
        info = json.loads(signed or "{}")
        if (info.get("provider") != pid or info.get("driver") != "http.openai_responses"
                or info.get("protocol") != "open_ai_responses"
                or len(info.get("consent") or "") != 64 or len(info.get("binding") or "") != 64):
            category = "unresolved"
        elif info.get("profile") == "codex.custom_http":
            category = "customResponses"
        elif info.get("profile") == "codex.openai_api_key":
            category = "openAiPreset"
        else:
            category = "otherProfile"
        stats[model][category] += 1
        if pool:
            pools[model].add(pool)
    return {"snapshotOnly": True, "grants": dict(totals), "fixed": [
        {"model": model, "codexPublished": model in products, "historicalPeakPools": previous.get(model),
         "independentPools": len(pools[model]), "byBinding": dict(stats[model]),
         "checkContinuity": model in products and not stats[model]["openAiPreset"]}
        for model in sorted(products | set(stats))]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("snapshot", type=Path, help="SQLite backup, never an application URL")
    parser.add_argument("--market-domain", help="include confirmed seller scopes for this Router domain (legacy grant inventory before v189)")
    args = parser.parse_args()
    with sqlite3.connect(args.snapshot.resolve(strict=True).as_uri()+"?mode=ro", uri=True) as c:
        c.execute("PRAGMA query_only = ON")
        c.execute("BEGIN")
        now = int(time.time()*1000)
        report = audit(c, now)
        if args.market_domain:
            report["admission"] = admission_inventory(c, args.market_domain, now)
    print(json.dumps(report, indent=2, ensure_ascii=False))
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
