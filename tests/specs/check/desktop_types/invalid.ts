const d = Deno.desktop;
// cancel() answers a boolean, not a promise.
d.authSession.cancel().then(() => {});
// ephemeral is a boolean.
d.authSession.start({ url: "https://x", callbackScheme: "x", ephemeral: 1 });
// Not an updater error code.
const code: Deno.desktop.AppUpdateErrorCode = "nope";
console.log(code);
// runOnMainThread runs native code, never a JavaScript callback.
declare const callback: Deno.UnsafeCallback<
  { parameters: ["pointer"]; result: "pointer" }
>;
d.runOnMainThread(callback);
// Not a sandbox mode or a file chooser.
const sandbox: Deno.desktop.PlatformFeatures["sandbox"] = "seccomp";
const chooser: Deno.desktop.PlatformFeatures["fileChooser"] = "zenity";
console.log(sandbox, chooser);
// Not a user verification result (DENEXT.md item 651).
const verification: Deno.desktop.UserVerificationResult = "nope";
console.log(verification);
// Not a default-browser result or a browsing-data kind (DENEXT.md item 653).
const browserResult: Deno.desktop.DefaultBrowserSetResult = "settings";
const clearKind: Deno.desktop.ClearBrowsingDataKind = "cookie";
console.log(browserResult, clearKind);
// Not a content rule action or an autofill event kind, and a web view is
// named by its id (DENEXT.md items 657 and 658).
const action: Deno.desktop.ContentRuleAction = "block-cookie";
const autofillKind: Deno.desktop.AutofillEventKind = "keyicon";
console.log(action, autofillKind);
d.contentRules.set("view", null);
// Not a FedCM request kind (DENEXT.md item 659).
const fedcmKind: Deno.desktop.FedcmRequestKind = "signin_needed";
console.log(fedcmKind);
