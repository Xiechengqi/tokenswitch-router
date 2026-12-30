import type { useLocaleText } from "@/components/i18n/locale-provider";

export function keyCommand(publicKey: string | null) {
  // Accept only a comment-free OpenSSH Ed25519 public key. No input fields enter the command.
  if (!publicKey || !/^ssh-ed25519 [A-Za-z0-9+/]{68}$/.test(publicKey)) return "";
  return `umask 077 && mkdir -p ~/.ssh && chmod 700 ~/.ssh && printf '\\n%s\\n' 'restrict,command="internal-sftp" ${publicKey}' >> ~/.ssh/authorized_keys && chmod 600 ~/.ssh/authorized_keys`;
}

export const fingerprintCommand = "ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub";

export function SetupCode({ children }: { children: string }) {
  return <code className="block min-w-0 select-all whitespace-pre-wrap wrap-anywhere rounded-lg border border-slate-300 bg-slate-50 p-3 font-mono text-xs leading-5">{children}</code>;
}

export function FingerprintCheck({ fingerprint, t }: { fingerprint: string; t: ReturnType<typeof useLocaleText>["t"] }) {
  return <>
    <p>{t("version.offsite.verify")}</p>
    <SetupCode>{fingerprintCommand}</SetupCode>
    <SetupCode>{fingerprint}</SetupCode>
  </>;
}
