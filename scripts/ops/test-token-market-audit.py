#!/usr/bin/env python3
"""Exercise audit alarms on an in-memory copy of a --token-market --keep fixture."""
import argparse
from pathlib import Path
import runpy
import sqlite3
import time

audit = runpy.run_path(str(Path(__file__).with_name("token-market-audit.py")))["audit"]


def verify(source):
    now = int(time.time() * 1000)
    with sqlite3.connect(":memory:") as db:
        source.backup(db)
        clean = audit(db, now)
        if not clean["passed"] or clean["migration"] < 186:
            raise ValueError("expected a clean v186+ golden-path fixture")
        # Each case shadows just one table. The real database is read-only.
        # Use unconstrained copies so we can model corruption independently
        # of the production write guards and roll it back between cases.
        cases = [
            ("movementCount", "market_journal_transactions", "DELETE FROM market_journal_transactions WHERE action='capture'"),
            ("unbalancedJournal", "market_journal_postings", "UPDATE market_journal_postings SET signed_units=signed_units+1"),
            ("currentCarry", "token_market_carry", "UPDATE token_market_carry SET numerator=numerator+1"),
            ("price", "token_market_orders", "UPDATE token_market_orders SET due_units=due_units+1 WHERE status='success'"),
            ("dailyDrift", "token_market_daily", "UPDATE token_market_daily SET gross=gross+1"),
            ("missingPermit", "token_market_attempts", "UPDATE token_market_attempts SET permit_ms=NULL"),
            ("unsupportedCharge", "token_market_attempts", "UPDATE token_market_attempts SET dispatched_ms=NULL"),
            ("unsafeReplacement", "token_market_attempts", "UPDATE token_market_attempts SET position=2 WHERE position=1"),
            ("permitDuringStop", "token_market_stops", """INSERT INTO token_market_stops
                (installation,share_id,owner,market,grant_revision,stopped_ms)
                SELECT json_extract(a.binding,'$.installation'),a.share_id,u.email_normalized,
                json_extract(a.binding,'$.email'),json_extract(a.binding,'$.grantRevision'),a.permit_ms-1
                FROM token_market_attempts a JOIN users u ON u.id=a.seller WHERE a.permit_ms IS NOT NULL LIMIT 1"""),
            ("stopBasis", "token_market_contracts", """UPDATE token_market_contracts
                SET stop_json=json_set(stop_json,'$.waived',-1) WHERE stop_json IS NOT NULL"""),
            ("decision", "token_market_contracts", """UPDATE token_market_contracts
                SET decision_json=json_set(decision_json,'$.cutoffMs',0) WHERE decision_json IS NOT NULL"""),
            ("decision", "token_market_contracts", """UPDATE token_market_contracts
                SET decision_json=json_set(decision_json,'$.usage.output',json_extract(decision_json,'$.usage.output')+1)
                WHERE json_type(decision_json,'$.usage.output')='integer'"""),
            ("unclosedFinalClaim", "token_market_orders", "UPDATE token_market_orders SET payout='credited' WHERE paid_units>0"),
            ("unprotectedException", "token_market_exceptions", """INSERT INTO token_market_exceptions(order_id,reason,created_ms)
                SELECT id,'late_usage_conflict',0 FROM token_market_orders WHERE payout='pending' LIMIT 1"""),
        ]
        if clean["migration"] >= 187:
            cases.extend([
                ("schedulePermit", "token_market_attempts", "UPDATE token_market_attempts SET permit_deadline_ms=permit_ms WHERE permit_ms IS NOT NULL"),
                ("schedulePermit", "token_market_attempts", "UPDATE token_market_attempts SET window_start_ms=permit_ms+1 WHERE permit_ms IS NOT NULL"),
                ("schedulePermit", "token_market_attempts", "UPDATE token_market_attempts SET schedule_revision=999999 WHERE permit_ms IS NOT NULL"),
                ("schedulePermit", "token_market_attempts", "UPDATE token_market_attempts SET schedule_revision=NULL WHERE permit_ms IS NOT NULL"),
                ("schedulePermit", "token_market_attempts", "UPDATE token_market_attempts SET window_end_ms=NULL,permit_deadline_ms=order_deadline_ms WHERE permit_ms IS NOT NULL"),
                ("schedulePermit", "token_market_schedule_versions", """UPDATE token_market_schedule_versions SET plan_json=
                 '{"mode":"weekly","timeZone":"UTC","rules":[{"days":[1],"startMinute":0,"endMinute":1}]}'"""),
                ("scheduleRefusal", "token_market_attempts", "UPDATE token_market_attempts SET result='schedule_closed' WHERE dispatched_ms IS NOT NULL"),
            ])
        if clean["migration"] >= 188:
            cases.extend([
                ("sourcePermit", "token_market_attempts", "UPDATE token_market_attempts SET initial_sources='[]'"),
                ("sourcePermit", "token_market_attempts", "UPDATE token_market_attempts SET permit_source=NULL"),
                ("sourcePermit", "token_market_attempts", """UPDATE token_market_attempts SET binding=json_set(binding,'$.admission.supplier','codex')"""),
                ("sourcePermit", "token_market_attempts", """UPDATE token_market_attempts SET binding=json_set(binding,'$.grantRevision',-1)"""),
                ("sourcePermit", "token_market_verifications", "UPDATE token_market_verifications SET models='[]'"),
                ("sourcePermit", "token_market_verifications", "UPDATE token_market_verifications SET expires_ms=1"),
                ("sourcePermit", "token_market_verifications", "UPDATE token_market_verifications SET retired_ms=created_ms-1"),
                ("listingPermit" if clean["migration"] >= 189 else "sourcePermit", "token_market_verifications",
                 "UPDATE token_market_verifications SET consent='different'"),
            ])
        if clean["migration"] >= 189:
            cases.extend([
                ("executionPermit", "token_market_attempts", """UPDATE token_market_attempts SET permit_source=json_set(permit_source,'$.execution',json('{"revision":1,"apis":[]}'))"""),
                ("executionReceipt", "token_market_attempts", """UPDATE token_market_attempts SET usage_revision=-1,permit_source=json_set(permit_source,'$.requireReceipt',json('true'))"""),
                ("listingPermit", "token_market_listings", "UPDATE token_market_listings SET scope='[]'"),
                ("listingPermit", "token_market_listings", "UPDATE token_market_listings SET applied_ms=NULL"),
                ("listingPermit", "token_market_listings", "UPDATE token_market_listings SET consent='wrong'"),
                ("listingPermit", "token_market_listings", "UPDATE token_market_listings SET expires_ms=1"),
                ("listingPermit", "token_market_orders", "UPDATE token_market_orders SET api='chat'"),
                ("listingPermit", "token_market_verifications", "UPDATE token_market_verifications SET apis='[]'"),
                ("listingPermit", "token_market_attempts", """UPDATE token_market_attempts SET permit_source=json_set(permit_source,'$.api','messages')"""),
            ])
        if clean["migration"] >= 235:
            cases.extend([
                ("movementCount", "token_market_orders", "UPDATE token_market_orders SET trial_value_units=0 WHERE paid_units>0"),
                ("trialMoney", "token_market_orders", "UPDATE token_market_orders SET trial_value_units=due_units WHERE paid_units>0"),
                ("price", "token_market_orders", "UPDATE token_market_orders SET trial_value_units=due_units+1 WHERE status='success'"),
            ])
        for alarm, table, change in cases:
            db.execute("SAVEPOINT fault")
            try:
                db.execute(f"CREATE TEMP TABLE {table} AS SELECT * FROM main.{table}")
                db.execute(change)
                result = audit(db, now)
                if result["passed"] or not result["failures"][alarm]:
                    raise AssertionError(f"missing alarm {alarm}, check fixture coverage")
            finally:
                db.execute("ROLLBACK TO fault")
                db.execute("RELEASE fault")
            print(f"detected {alarm}")
        if audit(db, now) != clean:
            raise AssertionError("fixture did not return to its original state")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fixture", type=Path, help="disposable golden-path database only")
    args = parser.parse_args()
    with sqlite3.connect(args.fixture.resolve(strict=True).as_uri() + "?mode=ro", uri=True) as c:
        c.execute("PRAGMA query_only=ON")
        verify(c)
