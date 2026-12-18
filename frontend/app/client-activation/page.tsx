"use client";

import { useEffect } from "react";

// Older registration emails and Routers link here. Sign-in now lives at
// /client-login/; keep every query parameter, including `reject=1`.
export default function ClientActivationRedirect() {
  useEffect(() => {
    location.replace("/client-login/" + location.search);
  }, []);
  return null;
}
