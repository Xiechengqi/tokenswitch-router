# API key lookup limits and Share client bans

## Router key errors

Router no longer bans an address for API key failures. Token Market, the unified gateway
and direct Share hosts share a failure budget per source IP in each Router process.

| Response | Action |
| --- | --- |
| 401 `api_key_missing` or `api_key_ambiguous` | Send one credential header. Token Market rejects duplicate headers. Neither case uses the budget. |
| 401 `api_key_wrong_type` | Use a dedicated `tm_live_` key from `/token-market/` for Token Market. For the gateway and Shares, get the account key at `/account/security/`. The budget is not used, and the key keeps working at its own address. |
| 401 `api_key_revoked` or `api_key_invalid` | Replace the stale key in the tool. Only an exact match to a retained revoked hash produces `api_key_revoked`. |
| 429 `api_key_attempts_limited` | Stop sending different invalid keys. Wait for `Retry-After: 3` before retrying an unfamiliar key. Recovery is automatic. |

Check `x-tokenswitch-error-scope: router` and `x-tokenswitch-error-code` to identify these
responses. The JSON body carries the same code and a message for the caller. Never collect
the key in a ticket or log.

- Each address can incur 20 failures in a burst and recovers one lookup every three seconds. A
  successful lookup, database failure, inactive account or access denial costs nothing.
- For up to 60 seconds, the same rejected hash from the same address gets the original
  401 reason without another lookup or charge. Retries do not extend that time.
- A key that authenticated within the last hour from any address bypasses the limit
  while its hash remains cached. Router still checks it on each call. A failed check
  removes it from the successful set. When the budget is empty, unfamiliar keys,
  including a valid key used for the first time, get 429 before lookup.
- Memory is bounded to 8,192 addresses, 32 rejected hashes per address and 32,768
  successful hashes. Look for `API key lookup limit reached` when an address runs out.
  Router logs this at most once per minute per tracked address.

## Share violations

- Ordinary downstream HTTP 401/403 responses and Router key errors cannot trigger a Share ban.
- A Share violation requires a trusted tokenswitch-client HTTP 401 or 403 with all three headers.

  ```text
  x-tokenswitch-error-code: tokenswitch_share_client_abuse
  x-tokenswitch-error-scope: share
  x-tokenswitch-abuse-reason: invalid_share_client_credential
  ```

  The other accepted reasons are `automated_credential_abuse` and `share_policy_abuse`.
  tokenswitch-client must strip provider-supplied copies of these reserved headers.

Ten accepted violations for one `(share_id, client_ip)` within ten minutes create a one-hour
ban. A Share ban affects inference endpoints for that Share only and persists across restarts.

## Deployment order

1. Deploy the Router fix that stops classifying arbitrary downstream 401/403 responses as
   authentication failures.
2. Deploy tokenswitch-client support for the reserved typed signal. Do not emit the signal until
   its provider-response header stripping is verified.
3. Confirm that Router migration 35 and the Share ban management UI are in place.
4. Verify logs for `typed abuse threshold reached` and confirm that the corresponding Share owner
   sees the IP only in the Share edit dialog.
5. Verify the same IP can still invoke another authorized Share.

## Verification

- Replaying ordinary provider or local-proxy 401/403 responses must not produce a ban log.
- A Share ban response is HTTP 403 with the following headers.

  ```text
  x-tokenswitch-error-code: tokenswitch_share_client_banned
  x-tokenswitch-error-scope: share
  Retry-After: <seconds>
  ```

- `GET /v1/shares/:share_id/client-bans` is owner-only and returns `Cache-Control: no-store`.
- Unban operations are idempotent and are recorded as `share.client_ban.unban` audit events.

## Recovery and rollback

If a typed signal is found to be incorrect, stop its emission in tokenswitch-client first. Existing
Share bans can be released by their owners from the Share edit dialog. Rolling Router back leaves
migration 35 and its history table in place. A Router predating that migration ignores the table.
Do not edit the database manually during normal recovery.
