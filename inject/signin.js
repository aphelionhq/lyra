// Passkeys need an app signed with an Apple or Microsoft entitlement, which Lyra does not have.
// Without this API Google offers the password and its other checks instead of a dead end.
if (/^accounts\.(google\.[a-z.]+|youtube\.com)$/.test(location.hostname)) {
  Object.defineProperty(window, "PublicKeyCredential", { value: undefined });
}
