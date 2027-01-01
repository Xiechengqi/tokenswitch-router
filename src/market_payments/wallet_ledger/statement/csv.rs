use super::*;
use axum::body::Body;
use axum::http::header;
use std::fmt::Write;

pub(crate) const LIMIT: i64 = 100_000;
pub(crate) const BATCH: i64 = 512;
const USD: i128 = 100 * crate::market_common::MONEY_UNITS_PER_MINOR as i128;

// Some fractions of 8,640,000 repeat. At 15 places even the accumulated
// rounding error across 100,000 lines is less than 0.001 ledger unit.
fn dollars(delta: i64) -> String {
    const SCALE: i128 = 1_000_000_000_000_000;
    let scaled = (i128::from(delta).abs() * SCALE + USD / 2) / USD;
    let sign = if delta < 0 { '-' } else { '+' };
    format!("{sign}{}.{:015}", scaled / SCALE, scaled % SCALE)
}

pub(crate) fn text(out: &mut String, value: &str) {
    out.push('"');
    // Never export an address embedded in a user-defined label either.
    if !value.strip_prefix('@').unwrap_or(value).contains('@') {
        if value.starts_with(['=', '+', '-', '@', '\t', '\r', '\n'])
            || value.trim_start().starts_with(['=', '+', '-', '@'])
        {
            out.push('\'');
        }
        for c in value.chars() {
            match c {
                '"' => out.push_str("\"\""),
                '\r' | '\n' => out.push(' '),
                _ => out.push(c),
            }
        }
    }
    out.push('"');
}

fn line(out: &mut String, e: Entry, at: &str, id: &str, zh: bool) {
    let market = match e.subject.market {
        Some(Market::Share) => "Share",
        Some(Market::Client) => "Client",
        Some(Market::Token) => "Token",
        None => "",
    };
    // A provider's termination credit must not expose the renter's alias.
    let title = if e.kind == Kind::ClientCompensation {
        ""
    } else {
        e.subject.title.as_deref().unwrap_or_default()
    };
    let (name, key) = if e.key.is_some() {
        ("Token", title)
    } else {
        (title, "")
    };
    // Always UTC (see the header). Spreadsheets do not read the RFC 3339 form.
    let at = at.get(..19).unwrap_or(at).replace('T', " ");
    for field in [
        at.as_str(),
        market,
        kind_name(e.kind, zh),
        name,
        key,
        e.model.as_deref().unwrap_or_default(),
    ] {
        text(out, field);
        out.push(',');
    }
    write!(out, "{},", dollars(e.delta)).unwrap();
    text(out, id);
    out.push_str("\r\n");
}

pub(super) struct Export {
    c: Connection,
    user: String,
    month: Month,
    zh: bool,
    through: i64,
    remaining: i64,
    cursor: (String, String),
    sql: String,
}

impl Export {
    pub(super) fn new(
        c: Connection,
        user: String,
        month: Month,
        zh: bool,
    ) -> Result<Self, AppError> {
        let through: i64 = c.query_row(
            "SELECT coalesce(max(rowid),0) FROM market_journal_postings",
            [],
            |r| r.get(0),
        )?;
        let remaining = c.query_row(
            &format!("SELECT count(*) FROM ({MOVEMENTS})"),
            params![user, month.start, "", month.end, through, LIMIT + 1],
            |r| r.get(0),
        )?;
        if remaining > LIMIT {
            return Err(AppError::coded_bad_request(
                "WALLET_CSV_LIMIT",
                if zh {
                    "本月超过 10 万笔流水。请按月分别导出，每月最多 10 万笔。"
                } else {
                    "More than 100,000 entries. Export one month at a time, up to 100,000 entries per month."
                },
                Value::Null,
            ));
        }
        let cursor = (month.start.clone(), String::new());
        Ok(Self {
            c,
            user,
            month,
            zh,
            through,
            remaining,
            cursor,
            sql: entries_sql(View::Export),
        })
    }

    fn batch(&mut self) -> db::Result<String> {
        let mut data = String::new();
        let mut query = self.c.prepare(&self.sql)?;
        let size = BATCH.min(self.remaining);
        let rows = query.query_map(
            params![
                self.user,
                self.cursor.0,
                self.cursor.1,
                self.month.end,
                self.through,
                size
            ],
            |r| Ok((entry(r)?, (r.get(7)?, r.get(8)?))),
        )?;
        let mut count = 0;
        for row in rows {
            let (e, cursor) = row?;
            self.cursor = cursor;
            line(&mut data, e, &self.cursor.0, &self.cursor.1, self.zh);
            count += 1;
        }
        if count != size {
            return Err(db::Error::Runtime("wallet export row count changed".into()));
        }
        self.remaining -= count;
        Ok(data)
    }

    pub(super) fn body(mut self) -> Body {
        Body::from_stream(async_stream::stream! {
            let columns = if self.zh {
                "时间(UTC),市场,类型,名称,Key,模型,金额 USD,流水号"
            } else {
                "Time (UTC),Market,Type,Name,Key,Model,Amount USD,Journal ID"
            };
            yield Ok::<_,db::Error>(format!("\u{feff}{columns}\r\n"));
            while self.remaining > 0 {
                match self.batch() {
                    Ok(data) => yield Ok(data),
                    Err(error) => {
                        tracing::error!(%error,"wallet export failed");
                        yield Err(error);
                        break;
                    }
                }
            }
        })
    }
}

pub(super) async fn download(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(query): Query<Request>,
) -> Result<impl IntoResponse, AppError> {
    let (c, user, month) = reader(&state, &headers, &query.month).await?;
    let zh = matches!(query.locale.as_deref(), Some("zh" | "zh-CN"));
    let export = Export::new(c, user, month, zh)?;
    Ok((
        no_store(),
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"wallet-{}.csv\"", query.month),
            ),
        ],
        export.body(),
    ))
}

fn kind_name(kind: Kind, zh: bool) -> &'static str {
    use Kind::*;
    let (en, cn) = match kind {
        TokenUsage => ("Token usage", "Token 用量"),
        TokenRefund => ("Token refund", "Token 退款"),
        TokenIncome => ("Token earnings", "Token 收入"),
        SharePayment => ("Share subscription", "Share 订阅"),
        ShareRenewal => ("Share renewal", "Share 续订"),
        ShareExpand => ("Share quota increase", "Share 扩容"),
        ShareWhole => ("Whole Share rental", "Share 整租"),
        ShareWholeRenewal => ("Whole Share renewal", "Share 整租续订"),
        ShareGroup => ("Share group purchase", "Share 拼团"),
        ShareGroupRenewal => ("Share group renewal", "Share 拼团续订"),
        ShareIncome => ("Share earnings", "Share 收入"),
        ShareRefund => ("Share refund", "Share 退款"),
        ShareDownRefund => ("Share downtime refund", "Share 中断退款"),
        ShareUnusedRefund => ("Refund for unused Share days", "Share 没用的天数退款"),
        ShareClaimRefund => ("Share claim refund", "Share 申诉退款"),
        ShareSeat => ("Share seat rental", "Share 车位租用"),
        ShareSeatRenewal => ("Share seat renewal", "Share 车位续租"),
        ShareUsage => ("Share usage", "Share 用量"),
        ShareAddon => ("Share add-on", "Share 加量包"),
        ShareAddonRefund => ("Share add-on refund", "Share 加量包退款"),
        ShareSeatRefund => ("Share seat refund", "Share 车位退款"),
        ShareCompensation => ("Share rental compensation", "Share 退租补偿"),
        ClientPayment => ("Client rental", "Client 租用"),
        ClientRenewal => ("Client renewal", "Client 续租"),
        ClientUsage => ("Client usage", "Client 用量"),
        ClientRefund => ("Client refund", "Client 退款"),
        ClientCompensation => ("Client rental compensation", "Client 退租补偿"),
        ClientReclaimPay => (
            "Paid by the seller for an early reclaim",
            "卖家提前收回的补偿",
        ),
        ServicePayment => ("Service subscription", "服务订阅"),
        ServiceRenewal => ("Service renewal", "服务续订"),
        ServiceUsage => ("Service usage", "服务用量"),
        ServiceRefund => ("Service refund", "服务退款"),
        ServiceDispute => ("Service dispute refund", "服务争议退款"),
        EarningConversion => ("Service earnings credited", "服务收益到账"),
        Topup => ("Balance top-up", "余额充值"),
        TopupReversal => ("Top-up refund", "充值退款"),
        ExternalRefund => ("Refund to original payment method", "原路退款"),
        TransferIn => ("Transfer received", "转账转入"),
        TransferOut => ("Transfer sent", "转账转出"),
        TransferReturnIn => ("Transfer returned to you", "转账退回入账"),
        TransferReturnOut => ("Transfer sent back", "退回转账"),
        VoucherIssue => ("Voucher issued", "发行卡密"),
        VoucherRedeem => ("Voucher redeemed", "卡密兑换入账"),
        LegacyTrade => ("Legacy balance trade", "旧版余额交易"),
        Reserved => ("Balance reserved", "余额预留"),
        Released => ("Reservation released", "解除预留"),
        Other => ("Wallet adjustment", "钱包调整"),
    };
    if zh { cn } else { en }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formula_prefixes_quotes_line_breaks_emails_and_signed_numbers() {
        for value in ["=1", "+1", "-1", "@SUM(A1)", "\t1", " +1"] {
            let mut field = String::new();
            text(&mut field, value);
            assert_eq!(field, format!("\"'{value}\""));
        }
        let mut field = String::new();
        text(&mut field, "a,\"b\"\nc");
        assert_eq!(field, "\"a,\"\"b\"\" c\"");
        field.clear();
        text(&mut field, "seller@example.org");
        assert_eq!(field, "\"\"");
        assert_eq!(dollars(-1), "-0.000000115740741");
        assert_eq!(dollars(8_640_000), "+1.000000000000000");
    }
}
