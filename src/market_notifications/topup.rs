use super::*;

pub(super) fn copy(event: &str, p: &Value) -> Option<LocalizedCopy> {
    let copy = &crate::notification_kinds::describe(event)?.copy;
    let order = email::field(p, "orderId").unwrap_or_default();
    let amount = email::amount(p).unwrap_or_default();
    let (zh, en) = if event == "topup_payment_not_found"
        && p["reportCount"].as_i64().is_some_and(|n| n >= 3)
    {
        (
            "站长没查到这笔付款。这一单已提交三次。",
            "The site owner couldn’t find this payment. You’ve used all three submissions.",
        )
    } else {
        (copy.summary_zh, copy.summary_en)
    };
    Some(LocalizedCopy {
        title_zh: copy.title_zh.into(),
        title_en: copy.title_en.into(),
        zh: format!("充值单 {order}（{amount}）。{zh}"),
        en: format!("Top-up {order} ({amount}). {en}"),
    })
}
