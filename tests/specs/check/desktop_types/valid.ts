// Every call is typed only: this file is checked, never run.
const d = Deno.desktop;

async function authSession(): Promise<string | null> {
  const caps: Deno.desktop.AuthSessionCapabilities = d.authSession
    .capabilities();
  if (!caps.supported) return null;
  setTimeout(() => {
    const cancelled: boolean = d.authSession.cancel();
    console.log(cancelled);
  }, 60_000);
  try {
    const { url } = await d.authSession.start({
      url: "https://idp.example/authorize",
      callbackScheme: "myapp",
      ephemeral: true,
    });
    return url;
  } catch (e) {
    const code: Deno.desktop.AuthSessionErrorCode =
      (e as Deno.desktop.AuthSessionError).code;
    return code;
  }
}

async function updater() {
  const u = d.updater;
  if (u.status().trial) {
    const confirmed: boolean = u.confirm();
    console.log(confirmed);
  }
  const found = await u.check("https://updates.example/app.json");
  if (found.available) {
    const { version, size } = await u.download({
      onProgress: (p) => console.log(p.transferred / p.total),
    });
    console.log(version, size);
    const staged = await u.stage({ allowUnsignedDev: false });
    console.log(staged.signature.identity);
    const { quitting }: { quitting: boolean } = u.applyAndRelaunch();
    console.log(quitting);
  }
  const code: Deno.desktop.AppUpdateErrorCode = "not_staged";
  console.log(code);
}

async function runOnMainThread(fn: Deno.UnsafeFnPointer<any>) {
  const value: bigint = await d.runOnMainThread(fn, null);
  console.log(value);
}

async function system() {
  const passkeyCaps = await d.passkeys.capabilities();
  console.log(passkeyCaps);
  const credential: string = await d.passkeys.get("{}");
  console.log(credential);
  await d.shortcuts.register("CommandOrControl+Shift+Space");
  const tag: string = await d.notifications.schedule({
    title: "Reminder",
    tag: "r1",
    at: new Date(Date.now() + 60_000),
  });
  d.notifications.cancel(tag);
  const screens = d.screens();
  const primary: typeof screens[number] | null = d.getPrimaryScreen();
  console.log(screens, primary, d.windowCapabilities(), d.menuCapabilities());
  const quitting: boolean = d.quit();
  console.log(quitting, d.launchUrls, d.launchFiles);
  const owner = await d.getSchemeOwner("myapp");
  console.log(owner);
}

async function platformFeatures() {
  const f = await d.platformFeatures();
  if (!f) return;
  const mode: "namespace" | "setuid" | "chromium" | "off" | null = f.sandbox;
  const sandboxReason: string | null = f.sandboxReason;
  const fileChooser: "portal" | "gtk" | null = f.fileChooser;
  const fileChooserReason: string | null = f.fileChooserReason;
  const cookies: "os" | "basic" | null = f.cookieEncryption;
  // DENEXT.md item 504: what holds the app's own process, and why.
  const held: "kernel" | "headless-only" | "none" | null = f.kernelSandbox;
  const heldReason: string | null = f.kernelSandboxReason;
  const opened: boolean = d.openExternal("https://example.com/");
  console.log(held, heldReason, opened);
  console.log(mode, sandboxReason, fileChooser, fileChooserReason, cookies);
}

// DENEXT.md item 637: the vibrancy state and rounded corners.
function backdrop(win: Deno.BrowserWindow) {
  const caps = d.windowCapabilities();
  const exact: boolean = caps.vibrancyState && caps.vibrancyCornerRadius;
  const state: Deno.VibrancyState = "active";
  const applied: boolean = win.setVibrancy("hud", { state, cornerRadius: 12 });
  const options: Deno.BackdropOptions = { cornerRadius: 8 };
  console.log(exact, applied, win.setBackgroundMaterial("mica", options));
}

// DENEXT.md item 651: the app as its web views' WebAuthn provider, and the
// platform authenticator behind it.
async function webAuthn() {
  const hook: boolean = d.webViewCapabilities().webauthnProvider;
  const installed: boolean = d.setWebAuthnProvider(async (request) => {
    const kind: "create" | "get" = request.kind;
    const origin: string = request.origin;
    const rpId: string = request.rpId;
    const hash: string = request.clientDataHash;
    const mediation: "optional" | "conditional" | "required" | "silent" =
      request.mediation;
    const view: number = request.webviewId;
    const aborted: boolean = request.signal.aborted;
    const challenge: unknown = request.options.challenge;
    console.log(origin, rpId, hash, mediation, view, challenge);
    if (aborted) return { type: "error", name: "AbortError", message: "gone" };
    if (kind === "create") return { type: "fallthrough" };
    return {
      type: "credential",
      credential: {
        id: "AQID",
        rawId: "AQID",
        type: "public-key",
        authenticatorAttachment: "platform",
        response: {
          authenticatorData: "SZYN",
          signature: "MEUC",
          userHandle: "dXNlcg",
        },
        clientExtensionResults: {},
      },
    };
  }, { platform: true, conditional: false });
  const removed: boolean = d.setWebAuthnProvider(null);
  const caps: Deno.desktop.AuthenticatorCapabilities = await d.authenticator
    .capabilities();
  const bound: boolean = caps.boundUserVerification && caps.secureEnclave;
  const why: string | undefined = caps.reason;
  const verification: Deno.desktop.UserVerification = await d.authenticator
    .verifyUser({ prompt: "Verify it's you", windowId: 0, timeoutMs: 30_000 });
  const verified: Deno.desktop.UserVerificationResult = verification.result;
  const notVerifiedBecause: string | undefined = verification.reason;
  const key: Deno.desktop.AuthenticatorKey = await d.authenticator.keys.create(
    "example.com.1",
    { requireUserVerification: true, hardwareOnly: false },
  );
  const protection: "secure-enclave" | "tpm" | "software" = key.protection;
  const uv: "none" | "os" | "app" = key.userVerification;
  const cose: string = key.cosePublicKey;
  const signature: Uint8Array = await d.authenticator.keys.sign(
    "example.com.1",
    new Uint8Array(32),
    {
      format: "der",
      prompt: "Use your passkey",
      polkitAction: "com.example.app.verify",
    },
  );
  const same: Deno.desktop.AuthenticatorKey = await d.authenticator.keys.get(
    "example.com.1",
  );
  const all: Deno.desktop.AuthenticatorKey[] = await d.authenticator.keys.list(
    "example.com.",
  );
  await d.authenticator.keys.delete("example.com.1");
  console.log(
    hook,
    installed,
    removed,
    bound,
    why,
    verified,
    notVerifiedBecause,
    protection,
    uv,
  );
  console.log(cose, signature, same, all);
}

export {
  authSession,
  backdrop,
  platformFeatures,
  runOnMainThread,
  system,
  updater,
  webAuthn,
};
