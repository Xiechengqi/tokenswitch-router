export function shareDisplayName(share: { subdomain?: string; shareName?: string } | undefined, shareId: string) {
  return share?.subdomain || share?.shareName || shareId;
}
