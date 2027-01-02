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
  const childSupported: boolean = caps.childWindow;
  const state: Deno.VibrancyState = "active";
  const applied: boolean = win.setVibrancy("hud", { state, cornerRadius: 12 });
  const options: Deno.BackdropOptions = { cornerRadius: 8 };
  const childOpts: Deno.BrowserWindowOptions = {
    parent: win,
    frameless: true,
    transparent: true,
    noActivate: true,
  };
  const byIdOpts: Deno.BrowserWindowOptions = { parent: win.windowId };
  console.log(
    exact,
    childSupported,
    applied,
    childOpts,
    byIdOpts,
    win.setBackgroundMaterial("mica", options),
  );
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

// DENEXT.md item 653: popups in windows of their own, tab dispositions,
// clearing browsing data and the default browser (laufey API 65).
async function laufey014(win: Deno.BrowserWindow) {
  const caps = d.webViewCapabilities();
  const popups: boolean = caps.popupWindows && caps.clearData;
  const view = win.createWebView({
    url: "https://example.com/",
    bounds: { x: 0, y: 0, width: 800, height: 600 },
    allowPopups: "window",
  });
  const where: number = view.windowId;
  const owner: Deno.BrowserWindow | null = view.window;
  view.addEventListener("new-window", (e) => {
    const url: string = e.detail.url;
    if (e.detail.disposition === "popup-window") {
      const popup: Deno.WebView = e.detail.webView;
      const opener: Deno.WebView | null = popup.opener;
      const ids: number = e.detail.windowId + e.detail.webviewId;
      popup.addEventListener("closed", () => popup.window === null);
      console.log(url, opener, ids);
    } else {
      const tab: "popup" | "tab" | "background-tab" | "foreground-tab" =
        e.detail.disposition;
      console.log(url, tab);
    }
  });
  const kinds: Deno.desktop.ClearBrowsingDataKind[] = ["cookies", "storage"];
  const cleared: Deno.desktop.ClearBrowsingDataResult = await d
    .clearBrowsingData({ partition: "ephemeral:t", kinds, since: new Date() });
  const left: Deno.desktop.ClearBrowsingDataKind[] = cleared.unsupported;
  const why: string | undefined = cleared.reason;
  await d.clearBrowsingData({ kinds: "all", since: 0 });
  await d.clearBrowsingData();
  const status: Deno.desktop.DefaultBrowserStatus = await d.defaultBrowser
    .status();
  const each: boolean = status.schemes.http && status.schemes.https &&
    status.isDefault && status.canSet;
  const reason: string | undefined = status.reason;
  const set = await d.defaultBrowser.set();
  const result: Deno.desktop.DefaultBrowserSetResult = set.result;
  const after: boolean = set.status.isDefault;
  console.log(popups, where, owner, left, why, each, reason, result, after);
}

// DENEXT.md items 657 and 658: content blocking and the autofill hook
// (laufey API 66 and 67).
async function contentBlocking(view: Deno.WebView) {
  const caps = d.webViewCapabilities();
  const blocking: boolean = caps.contentBlocking && caps.contentBlockedCount;
  const json = JSON.stringify([{
    trigger: { "url-filter": "ads\\.example\\.com" },
    action: { type: "block" },
  }]);
  const compiled: Deno.desktop.ContentRulesCompileResult = await d.contentRules
    .compile("ads", json);
  const unenforced: Deno.desktop.ContentRuleAction[] = compiled.unenforced;
  try {
    await d.contentRules.compile("bad", "[{}]");
  } catch (e) {
    const index: number | undefined = (e as Deno.desktop.ContentRulesError)
      .ruleIndex;
    console.log(index);
  }
  d.contentRules.set(view.id, ["ads"]);
  d.contentRules.set(view.id, null);
  d.contentRules.setForPartition("persist:browser", ["ads"]);
  d.contentRules.allowSites(view.id, ["example.org"]);
  const blocked: number | null = d.contentRules.blockedCount(view.id);
  const enforced: Deno.desktop.ContentRuleAction[] = d.contentRules.actions();
  await d.contentRules.remove("ads");
  console.log(blocking, unenforced, blocked, enforced);
}

function autofill() {
  const caps: Deno.desktop.AutofillCapabilities = d.autofillCapabilities();
  const where: boolean = caps.isolatedWorld && caps.mainWorld &&
    caps.sameOriginFrames && caps.crossOriginFrames;
  const hooked: boolean = d.setAutofillHandler(async (event) => {
    const origin: string = event.frame.origin;
    const partition: string | null = event.partition;
    switch (event.kind) {
      case "form-found": {
        const fields = event.forms.flatMap((f) => f.fields.map((x) => x.id));
        return {
          kind: "offer",
          fields,
          accounts: [{ id: "a1", label: "me@example.com", site: origin }],
          generate: true,
        };
      }
      case "pick":
        if (event.userActivation && event.accountId !== "generate") {
          return { kind: "fill", values: { [event.formId]: "secret" } };
        }
        return { kind: "none" };
      case "submit": {
        const values: Record<string, string> = event.values;
        console.log(values, partition);
        return;
      }
      default:
        return undefined;
    }
  });
  d.setAutofillHandler(() => ({ kind: "none" }));
  d.setAutofillHandler(null);
  d.addEventListener("autofillrefused", (e) => {
    const kind: Deno.desktop.AutofillEventKind = e.detail.kind;
    const answer: "offer" | "fill" | "none" = e.detail.answer;
    const id: number = e.detail.id;
    console.log(kind, answer, id);
  });
  console.log(where, hooked);
}

// DENEXT.md item 659: FedCM, the browser role (laufey API 68).
function fedcm() {
  const caps: Deno.desktop.FedcmCapabilities = d.fedcmCapabilities();
  const where: boolean = caps.isolatedWorld || caps.mainWorld;
  const hooked: boolean = d.setFedcmHandler(async (request) => {
    const rp: string = request.rp.origin + request.rp.topOrigin;
    const idp: string | undefined = request.idp.name ?? request.idp.iconUrl;
    const mode: Deno.desktop.FedcmMode = request.mode;
    const context: Deno.desktop.FedcmContext = request.context;
    const partition: string = request.partition;
    const ids: number = request.webviewId + request.windowId + request.id;
    console.log(rp, idp, mode, context, partition, ids);
    switch (request.kind) {
      case "choose": {
        const first: Deno.desktop.FedcmAccount | undefined =
          request.accounts[0];
        if (first === undefined) return { cancel: true };
        const shown: string | undefined = first.email ?? first.pictureUrl;
        const returning: boolean = first.returning;
        console.log(shown, returning);
        return { accountId: first.id, disclosureTextShown: !returning };
      }
      case "signin-needed": {
        const login: string = request.loginUrl;
        console.log(login);
        if (!request.canRetry) return { cancel: true };
        setTimeout(() => {
          const taken: boolean = request.respond({ retry: true });
          console.log(taken);
        }, 0);
        return undefined;
      }
    }
  });
  d.setFedcmHandler(() => ({ cancel: true }));
  d.setFedcmHandler((request) => {
    request.respond({ accountId: "1" });
  });
  d.setFedcmHandler(null);
  d.addEventListener("fedcmrefused", (e) => {
    const kind: Deno.desktop.FedcmRequestKind = e.detail.kind;
    const id: number = e.detail.id;
    console.log(kind, id);
  });
  d.addEventListener("fedcmcancel", (e) => {
    const id: number = e.detail.id;
    console.log(id);
  });
  console.log(where, hooked);
}

// API 71: Wave 2 media/PiP, Wave 3 CDP, Wave 4 extensions, Speech Recognition.
async function waves2To4AndSpeech(view: Deno.WebView) {
  const wc = d.webViewCapabilities();
  const capsOk: boolean = wc.pictureInPicture && wc.mediaControls &&
    wc.mediaSession && wc.cdp && wc.cdpNative && wc.extensions;
  const sttOk: boolean = d.windowCapabilities().speechRecognition;
  view.setMuted(true);
  const muted: boolean = view.isMuted();
  const pip: boolean = await view.togglePictureInPicture();
  const ms: Deno.WebViewMediaState = await view.mediaState();
  const cdp: Deno.WebViewCdpSession = await view.enableCdp();
  const stoppedCdp: boolean = view.disableCdp();
  view.openDevTools({ mode: "cdp" });
  const ext: Deno.WebViewExtensionInfo = await d.loadWebViewExtension(
    "webview:default",
    "/tmp/ext",
  );
  const exts: Deno.WebViewExtensionInfo[] = await d.listWebViewExtensions(
    "webview:default",
  );
  await d.setWebViewExtensionEnabled("webview:default", ext.id, false);
  d.openWebViewExtensionPopup("webview:default", ext.id, view.id);
  d.respondWebViewExtensionPermission(1, true);
  await d.removeWebViewExtension("webview:default", ext.id);
  const off = d.speechRecognition.onEvent((ev) => {
    if (ev.type === "result") console.log(ev.transcript, ev.isFinal);
  });
  d.speechRecognition.start({ lang: "en-US", onDeviceOnly: true });
  const locales: string[] = await d.speechRecognition.locales();
  d.speechRecognition.stop();
  off();
  console.log(capsOk, sttOk, muted, pip, ms, cdp, stoppedCdp, exts, locales);
}

// API 72: tab suspension, CPU%, full-page/clipped capture, cookies, Now Playing, isolatedProcess.
async function api72Features(win: Deno.BrowserWindow, view: Deno.WebView) {
  const wc = d.webViewCapabilities();
  const capsOk: boolean = wc.suspend && wc.captureFullPage && wc.captureClip &&
    wc.cookies && wc.isolatedProcess;
  const isoView = win.createWebView({
    url: "https://example.com",
    bounds: { x: 0, y: 0, width: 400, height: 300 },
    isolatedProcess: true,
  });
  const suspended: boolean = await view.setSuspended(true);
  const isSusp: boolean = view.isSuspended();
  const pInfo: Deno.WebViewProcessInfo = await view.processInfo();
  const cpu: number | undefined = pInfo.cpuPercent;
  const fullPng: Uint8Array = await view.capture({ fullPage: true });
  const clipPng: Uint8Array = await view.capture({
    format: "png",
    clip: { x: 10, y: 20, width: 200, height: 100 },
  });
  const cookies: Deno.WebViewCookie[] = await d.listWebViewCookies(
    "webview:default",
    "example.com",
  );
  const deleted: number = await d.deleteWebViewCookie("webview:default", {
    name: "sid",
    domain: "example.com",
    path: "/",
  });
  view.setNowPlaying({
    title: "Song",
    artist: "Artist",
    album: "Album",
    playing: true,
    durationSec: 180,
    positionSec: 12,
    canNext: true,
    canPrevious: true,
  });
  view.setNowPlaying(null);
  view.addEventListener("media-command", (ev) => {
    const cmd: Deno.WebViewMediaCommand = ev.detail;
    console.log(cmd.command, cmd.positionSec);
  });
  console.log(
    capsOk,
    isoView.id,
    suspended,
    isSusp,
    cpu,
    fullPng.byteLength,
    clipPng.byteLength,
    cookies.length,
    deleted,
  );
}

// API 73: autoplayPolicy, backgroundColor, pauseAllMediaPlayback, setMediaPlaybackSuspended.
function api73Features(win: Deno.BrowserWindow, view: Deno.WebView) {
  const wc = d.webViewCapabilities();
  const capsOk: boolean = wc.autoplayPolicy && wc.backgroundColor &&
    wc.mediaPlaybackSuspension;
  const styledView = win.createWebView({
    url: "https://example.com",
    bounds: { x: 0, y: 0, width: 400, height: 300 },
    autoplayPolicy: "no-audio",
    backgroundColor: "#112233cc",
  });
  view.pauseAllMediaPlayback();
  view.setMediaPlaybackSuspended(true);
  view.setMediaPlaybackSuspended(false);
  console.log(capsOk, styledView.id);
}

// API 74: showInactive, app activation, programmatic downloadURL, accessibility settings.
async function api74Features(win: Deno.BrowserWindow, view: Deno.WebView) {
  const winCaps = d.windowCapabilities();
  const wvCaps = d.webViewCapabilities();
  const pf = await d.platformFeatures();
  const capsOk: boolean = winCaps.showInactive && wvCaps.downloadURL &&
    (pf?.window?.showInactive ?? false);
  win.showInactive();
  win.downloadURL("https://example.com/archive.zip");
  win.downloadURL("https://example.com/archive.zip", { filename: "a.zip" });
  view.downloadURL("https://example.com/file.zip");
  view.downloadURL("https://example.com/file.zip", { prompt: false });
  win.setBackgroundMaterial("acrylic", { state: "active" });
  win.setBackgroundMaterial("acrylic", { vibrancyState: "active" });
  const active: boolean = d.isActive();
  const offAct: () => void = d.onActivate(() => {});
  const offDeact: () => void = d.onDeactivate(() => {});
  d.addEventListener("activate", (_ev: Event) => {});
  d.addEventListener("deactivate", (_ev: Event) => {});
  const a11y: Deno.desktop.AccessibilitySettings = d.getAccessibilitySettings();
  const a11yOk: boolean = a11y.reduceMotion && a11y.highContrast &&
    a11y.invertedColors && a11y.reduceTransparency && a11y.screenReader;
  const offA11y: () => void = d.onAccessibilityChange((settings) => {
    const rm: boolean = settings.reduceMotion;
    console.log(rm);
  });
  d.addEventListener("accessibilitychange", (ev) => {
    const sr: boolean = ev.detail.screenReader;
    console.log(sr);
  });
  offAct();
  offDeact();
  offA11y();
  console.log(capsOk, active, a11yOk);
}

export {
  api72Features,
  api73Features,
  api74Features,
  authSession,
  autofill,
  backdrop,
  contentBlocking,
  fedcm,
  laufey014,
  platformFeatures,
  runOnMainThread,
  system,
  updater,
  waves2To4AndSpeech,
  webAuthn,
};
