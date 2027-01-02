// Copyright 2018-2026 the Deno authors. MIT license.

/// <reference no-default-lib="true" />
/// <reference lib="deno.ns" />
/// <reference lib="deno.window" />
/// <reference lib="deno.shared_globals" />
/// <reference lib="deno.webstorage" />
/// <reference lib="esnext" />
/// <reference lib="deno.cache" />
/// <reference lib="es2022.intl" />

declare interface UIEventInit extends EventInit {
  detail?: number;
  view?: null;
}

declare class UIEvent extends Event {
  constructor(type: string, init?: UIEventInit);
  readonly detail: number;
  readonly view: null;
}

declare interface FocusEventInit extends UIEventInit {
  relatedTarget?: EventTarget | null;
}

declare class FocusEvent extends UIEvent {
  constructor(type: string, init?: FocusEventInit);
  readonly relatedTarget: EventTarget | null;
}

declare interface KeyboardEventInit extends UIEventInit {
  key?: string;
  code?: string;
  location?: number;
  ctrlKey?: boolean;
  shiftKey?: boolean;
  altKey?: boolean;
  metaKey?: boolean;
  repeat?: boolean;
  isComposing?: boolean;
}

declare class KeyboardEvent extends UIEvent {
  constructor(type: string, init?: KeyboardEventInit);
  readonly key: string;
  readonly code: string;
  readonly location: number;
  readonly ctrlKey: boolean;
  readonly shiftKey: boolean;
  readonly altKey: boolean;
  readonly metaKey: boolean;
  readonly repeat: boolean;
  readonly isComposing: boolean;
  getModifierState(key: string): boolean;
}

declare interface MouseEventInit extends UIEventInit {
  button?: number;
  buttons?: number;
  clientX?: number;
  clientY?: number;
  screenX?: number;
  screenY?: number;
  ctrlKey?: boolean;
  shiftKey?: boolean;
  altKey?: boolean;
  metaKey?: boolean;
}

declare class MouseEvent extends UIEvent {
  constructor(type: string, init?: MouseEventInit);
  readonly button: number;
  readonly buttons: number;
  readonly clientX: number;
  readonly clientY: number;
  readonly screenX: number;
  readonly screenY: number;
  readonly ctrlKey: boolean;
  readonly shiftKey: boolean;
  readonly altKey: boolean;
  readonly metaKey: boolean;
  getModifierState(key: string): boolean;
}

declare interface WheelEventInit extends MouseEventInit {
  deltaX?: number;
  deltaY?: number;
  deltaZ?: number;
  deltaMode?: number;
}

declare class WheelEvent extends MouseEvent {
  constructor(type: string, init?: WheelEventInit);
  readonly deltaX: number;
  readonly deltaY: number;
  readonly deltaZ: number;
  readonly deltaMode: number;
}

declare type NotificationPermission = "default" | "denied" | "granted";
declare type NotificationDirection = "auto" | "ltr" | "rtl";

/** An action button on a notification (the Web Notifications shape). */
declare interface NotificationAction {
  /** Identifies the button: the `action` of the `"action"` event. */
  action: string;
  /** The button's label. */
  title: string;
}

declare interface NotificationOptions {
  body?: string;
  /** Kept on the object; also stored with the OS notification as JSON (at
   * most 4 KiB), so a click after a restart
   * ({@linkcode Deno.desktop.NotificationResponseDetail}) gets it back. A
   * value JSON can't represent stays on the object only. */
  data?: any;
  /** Action buttons. A click on one fires the notification's `"action"`
   * event (not `"click"`). Shown on macOS, Windows (up to five) and Linux
   * servers that support actions; see
   * {@linkcode Deno.desktop.NotificationCapabilities.actions}. */
  actions?: NotificationAction[];
  dir?: NotificationDirection;
  icon?: string;
  lang?: string;
  badge?: string;
  requireInteraction?: boolean;
  silent?: boolean | null;
  tag?: string;
}

declare interface NotificationPermissionCallback {
  (permission: NotificationPermission): void;
}

/** The event a click on a notification's action button fires. */
declare interface NotificationActionEvent extends Event {
  /** The `action` of the clicked {@linkcode NotificationAction}. */
  readonly action: string;
}

declare interface NotificationEventMap {
  /** The body was clicked. */
  click: Event;
  /** An action button was clicked. */
  action: NotificationActionEvent;
  close: Event;
  error: Event;
  show: Event;
}

declare interface Notification extends EventTarget {
  readonly title: string;
  readonly body: string;
  readonly data: any;
  readonly dir: NotificationDirection;
  readonly icon: string;
  readonly lang: string;
  readonly badge: string;
  readonly tag: string;
  readonly silent: boolean | null;
  readonly requireInteraction: boolean;

  onclick: ((this: Notification, ev: Event) => any) | null;
  onaction: ((this: Notification, ev: NotificationActionEvent) => any) | null;
  onclose: ((this: Notification, ev: Event) => any) | null;
  onerror: ((this: Notification, ev: Event) => any) | null;
  onshow: ((this: Notification, ev: Event) => any) | null;

  close(): void;

  addEventListener<K extends keyof NotificationEventMap>(
    type: K,
    listener: (this: Notification, ev: NotificationEventMap[K]) => any,
    options?: boolean | AddEventListenerOptions,
  ): void;
  addEventListener(
    type: string,
    listener: EventListenerOrEventListenerObject,
    options?: boolean | AddEventListenerOptions,
  ): void;
  removeEventListener<K extends keyof NotificationEventMap>(
    type: K,
    listener: (this: Notification, ev: NotificationEventMap[K]) => any,
    options?: boolean | EventListenerOptions,
  ): void;
  removeEventListener(
    type: string,
    listener: EventListenerOrEventListenerObject,
    options?: boolean | EventListenerOptions,
  ): void;
}

/** Web Notifications API.
 *
 * Construct a notification to display it. Only available in apps
 * compiled with `deno desktop`.
 *
 * Notification permission is checked against the OS (e.g. macOS User
 * Notifications). {@linkcode Notification.permission} reports the
 * cached result of the most recent query/request, and
 * {@linkcode Notification.requestPermission} triggers a system prompt
 * if the user has not yet decided.
 *
 * The Web Notifications API specifies `icon` as a URL string. The
 * desktop runtime can only resolve `data:` URLs synchronously; other
 * URL schemes are accepted (the value round-trips through the
 * {@linkcode Notification.icon} property) but the OS notification is
 * shown without an icon.
 */
declare var Notification: {
  prototype: Notification;
  new (title: string, options?: NotificationOptions): Notification;
  readonly permission: NotificationPermission;
  /** 5 where action buttons are shown, else 0. */
  readonly maxActions: number;
  requestPermission(
    deprecatedCallback?: NotificationPermissionCallback,
  ): Promise<NotificationPermission>;
};

/** Permissions API state value. Mirrors the Web Permissions API. */
declare type PermissionState = "granted" | "denied" | "prompt";

declare interface PermissionStatusEventMap {
  change: Event;
}

declare interface PermissionStatus extends EventTarget {
  readonly name: string;
  readonly state: PermissionState;
  onchange: ((this: PermissionStatus, ev: Event) => any) | null;

  addEventListener<K extends keyof PermissionStatusEventMap>(
    type: K,
    listener: (
      this: PermissionStatus,
      ev: PermissionStatusEventMap[K],
    ) => any,
    options?: boolean | AddEventListenerOptions,
  ): void;
  addEventListener(
    type: string,
    listener: EventListenerOrEventListenerObject,
    options?: boolean | AddEventListenerOptions,
  ): void;
  removeEventListener<K extends keyof PermissionStatusEventMap>(
    type: K,
    listener: (
      this: PermissionStatus,
      ev: PermissionStatusEventMap[K],
    ) => any,
    options?: boolean | EventListenerOptions,
  ): void;
  removeEventListener(
    type: string,
    listener: EventListenerOrEventListenerObject,
    options?: boolean | EventListenerOptions,
  ): void;
}

declare var PermissionStatus: {
  prototype: PermissionStatus;
};

declare interface PermissionDescriptor {
  name: string;
}

declare interface Permissions {
  query(descriptor: PermissionDescriptor): Promise<PermissionStatus>;
}

/** Read from and write plain text to the system clipboard. A subset of the
 * web [Clipboard API](https://developer.mozilla.org/en-US/docs/Web/API/Clipboard);
 * only the text methods are backed by `deno desktop`. */
declare interface Clipboard extends EventTarget {
  /** Resolve with the clipboard's text content, or an empty string when the
   * clipboard is empty or holds no text.
   *
   * Rejects if the clipboard doesn't respond — on Linux the read is serviced
   * by whichever application owns the selection, so an unresponsive one
   * fails rather than resolving to an empty string it can't be told apart
   * from. */
  readText(): Promise<string>;
  /** Replace the clipboard's content with `data`. An empty string clears the
   * clipboard.
   *
   * Resolving means the write completed; it rejects if the clipboard doesn't
   * respond. */
  writeText(data: string): Promise<void>;
}

/** `Clipboard` has no constructor: the only instance is
 * {@linkcode Navigator.clipboard}. */
declare var Clipboard: {
  prototype: Clipboard;
};

/** Extends the {@linkcode Navigator} provided by `deno.window` with the
 * Permissions and Clipboard API surface available to `deno desktop` apps. */
declare interface Navigator {
  readonly permissions: Permissions;
  readonly clipboard: Clipboard;
}

declare namespace Deno {
  export {}; // stop default export type behavior

  /** The application version read from `deno.json` at compile time, or
   * `null` if no version was configured. Only available in apps compiled
   * with `deno desktop`. */
  export const desktopVersion: string | null;

  export interface AutoUpdateOptions {
    /** Base URL of the release server hosting `latest.json` and patch
     * files. Defaults to `desktop.release.baseUrl` from `deno.json` when
     * configured; required otherwise.
     *
     * Must be an `https:` URL — non-HTTPS URLs are refused. */
    url?: string;
    /** Poll interval in milliseconds. If omitted, only a single check is
     * performed ~1s after the call; pass an interval to keep checking for
     * the lifetime of the process. */
    interval?: number;
    /** Base64-encoded 32-byte Ed25519 public key to check the release
     * manifest with before any patch is downloaded.
     *
     * Optional: the patch is always verified against the key baked into
     * the app at compile time (deno.json `desktop.release.publicKey`), and
     * without that key no patch is applied. `latest.json` must carry a
     * top-level `signature` (base64 Ed25519 signature) over a `signed`
     * field holding the manifest JSON as a string; only the contents of the
     * verified `signed` payload are trusted. */
    publicKey?: string;
    /** Called once an update has been downloaded, verified, and staged for
     * the next launch. Receives the version string being staged. */
    onUpdateReady?: (version: string) => void;
    /** Called if the previous launch's update failed to start and was
     * automatically rolled back to the prior version. Receives a
     * human-readable reason. */
    onRollback?: (reason: string) => void;
  }

  /** Start checking a release server for over-the-air updates.
   *
   * Updates are delivered as binary diffs against the app's native
   * library, so only the bytes that changed between versions are
   * downloaded. On each check, the manifest at `<url>/latest.json` is
   * fetched and its `version` compared against {@linkcode
   * Deno.desktopVersion}:
   *
   * - The manifest must be signed with the key in deno.json
   *   `desktop.release.publicKey` (baked into the app at compile time); an
   *   unsigned or invalid manifest gets no patch, and an app built without
   *   the key doesn't check for updates at all.
   * - The signed payload names the app (`app`: `desktop.app.identifier`,
   *   else the app name), expires (`expiresAt`, an RFC 3339 time from which
   *   it is refused) and carries a `sequence`, an integer that only grows:
   *   the app records the highest it accepted and refuses a lower one. Its
   *   `version` must be a higher semver than the running one.
   * - If the signed manifest lists a patch from the currently running
   *   version (under `patches[<currentVersion>]`, as
   *   `{ name, sha256, targetSha256 }`), that patch is downloaded, checked
   *   against its signed SHA-256, applied, the result checked against
   *   `targetSha256`, and staged for the next launch. Staging needs
   *   `--allow-ffi` and write access to the app's installed library.
   * - `onUpdateReady` is then invoked. The new version takes effect the
   *   next time the app starts.
   *
   * The staged update is swapped in atomically on the next launch, with
   * the previous version kept as a backup. If the updated app fails to
   * start, it is automatically rolled back to the backup and `onRollback`
   * is invoked shortly after the next `autoUpdate` call.
   *
   * The release server URL may be passed directly, supplied via
   * {@linkcode AutoUpdateOptions.url}, or configured once in `deno.json`
   * under `desktop.release.baseUrl` (in which case it can be omitted).
   * A single check runs ~1s after the call; pass `interval` to keep
   * polling.
   *
   * Because updates rewrite the app's own library file in place, they only
   * apply where the running process can write to its installed files. This
   * works for self-contained, user-writable installs (a `.app` bundle or a
   * loose binary in the user's home directory, a writable AppImage next to
   * its data). It does **not** work for read-only or system-owned installs
   * — an AppImage mounted read-only, or an app installed under `/usr` from
   * an `rpm`/`deb` package owned by `root`. In those cases the write fails,
   * the failure is logged, and the update is skipped; distribute updates
   * through the system package manager instead.
   *
   * Only available in apps compiled with `deno desktop`.
   *
   * ```ts
   * Deno.autoUpdate({
   *   url: "https://releases.example.com/myapp",
   *   interval: 60 * 60 * 1000, // hourly
   *   publicKey: "b64EncodedEd25519PublicKey==",
   *   onUpdateReady(version) {
   *     console.log(`v${version} staged; restart to apply`);
   *   },
   *   onRollback(reason) {
   *     console.warn(`update rolled back: ${reason}`);
   *   },
   * });
   * ```
   */
  export function autoUpdate(url: string): void;
  export function autoUpdate(options?: AutoUpdateOptions): void;

  export interface OpenDevtoolsOptions {
    /** Inspect the CEF renderer isolate. @default {true} */
    renderer?: boolean;
    /** Inspect the Deno runtime isolate. @default {true} */
    deno?: boolean;
  }

  /** Options of {@linkcode BrowserWindow.bind}.
   *
   * @category Desktop
   * @experimental
   */
  export interface BrowserWindowBindOptions {
    /** Documents besides the app's own that may call the binding: their
     * origins (`"https://idp.example"`, `"null"` for an opaque one), or
     * `"*"` for any document. */
    origins?: "*" | readonly string[];
    /** Call the handler with the calling document first
     * ({@linkcode BrowserWindowBindCaller}), then the page's arguments. */
    withCaller?: boolean;
  }

  /** The document that called a binding (`bind(..., { withCaller: true })`).
   *
   * @category Desktop
   * @experimental
   */
  export interface BrowserWindowBindCaller {
    /** Its origin as the browser serializes it (`"myapp://app"`,
     * `"http://127.0.0.1:5173"`, `"null"`). */
    origin: string;
    windowId: number;
  }

  export interface BrowserWindowOptions {
    title?: string;
    /** @default {800} */
    width?: number;
    /** @default {600} */
    height?: number;
    x?: number;
    y?: number;
    /** @default {true} */
    resizable?: boolean;
    /** @default {false} */
    alwaysOnTop?: boolean;
    /** Overall window opacity as a uniform factor in the range `0`–`1`, where
     * `1` is fully opaque (the default) and `0` is fully transparent. Fades the
     * entire window — web content and native chrome alike — like CSS `opacity`.
     * This is distinct from {@linkcode transparent}, which makes the background
     * transparent while honoring the page's own per-pixel alpha. Out-of-range
     * values are clamped. Can also be changed at runtime with
     * {@linkcode BrowserWindow.setOpacity}.
     *
     * @default {1} */
    opacity?: number;
    /** Remove the title bar and standard window chrome (border, traffic
     * light / caption buttons). Set at creation time only.
     *
     * @default {false} */
    frameless?: boolean;
    /** Create the window as a floating, non-activating utility "panel": it
     * floats above normal windows and does not activate the app or steal key
     * focus from the foreground app when shown. Combined with
     * {@linkcode frameless} and {@linkcode Tray.getBounds}, this is the
     * configuration used for tray / menu-bar popovers. Set at creation time
     * only.
     *
     * @default {false} */
    noActivate?: boolean;
    transparentTitlebar?: boolean;
    /** Give the window a transparent background so the web content's own alpha
     * composites against whatever is behind the window. Any region the page
     * leaves transparent (e.g. a `transparent` root background) shows the
     * desktop through it. Often combined with {@linkcode frameless}. Distinct
     * from {@linkcode opacity}, which uniformly fades the whole window. Set at
     * creation time only.
     *
     * Supported with the system WebView on macOS, Linux (on a compositing
     * window manager) and, from runtime 3.0.0-denext.6, Windows (WebView2);
     * ignored by the CEF backend, which paints an opaque window background
     * (`Deno.desktop.windowCapabilities().transparent`).
     *
     * @default {false} */
    transparent?: boolean;
    /** `false` creates the window hidden: nothing is on screen until
     * {@linkcode BrowserWindow.show} (no flash of an empty window). The
     * adopted bootstrap window stays hidden too (no reveal on first load).
     *
     * @default {true} */
    show?: boolean;
    /** A desktop overlay surface: on a Wayland compositor with
     * wlr-layer-shell (wlroots compositors, KDE Plasma, COSMIC) a layer
     * surface above every window, on every workspace, out of the task list
     * and placeable with {@linkcode BrowserWindow.setPosition}; an ordinary
     * window elsewhere (`windowCapabilities().layerShell`). Creation time
     * only.
     *
     * @default {false} */
    overlay?: boolean;
    /** See {@linkcode BrowserWindow.setSkipTaskbar}. */
    skipTaskbar?: boolean;
    /** What the page does while the window is not on screen (created with
     * `show: false`, hidden, minimized or covered), like Electron's
     * `webPreferences.backgroundThrottling`. `true` (the default): it keeps
     * running with its timers slowed down (about once a second on macOS),
     * and its events, messages and sockets are handled. `false`: its timers
     * keep their rate, for a hidden window that does the app's background
     * work. Creation time only: the first window takes over the window the
     * app started with only when this agrees with that window's
     * (`desktop.initialWindow.backgroundThrottling`, `true` by default), so
     * an app whose main window must stay unthrottled sets that key to
     * `false` too.
     *
     * macOS (the system WebView, macOS 14+, from runtime 3.0.0-denext.8):
     * WebKit used to freeze the page of a window created hidden about a
     * second after it loaded, until the window showed; it is now throttled
     * instead. Windows (WebView2), Linux (WebKitGTK) and the CEF backend
     * throttle a hidden page without freezing it and ignore the option.
     *
     * @default {true} */
    backgroundThrottling?: boolean;
    /** How the window is hidden on macOS (the system WebView). `"invisible"`
     * (the default): {@linkcode BrowserWindow.hide} and `show: false` keep
     * the window ordered in but invisible (fully transparent, clicks passing
     * through, never key or main, out of window cycling, Mission Control, the
     * Window menu and screen sharing), so a page with `backgroundThrottling:
     * false` keeps its timers' rate; a full-screen window is ordered out all
     * the same. `"orderOut"`: the window is really removed, and macOS then
     * throttles its page. Other platforms ignore it. Creation time only: the
     * first window takes over the window the app started with only when this
     * agrees with `desktop.initialWindow.macosHiddenMode`.
     *
     * @default {"invisible"} */
    macosHiddenMode?: "invisible" | "orderOut";
    /** Attach this window to an open parent window as an OS child / owned
     * window ordered immediately above the parent (without requiring
     * `alwaysOnTop`). Accepts an open {@linkcode BrowserWindow} instance or
     * its numeric `windowId`. Throws if the parent is unknown/closed or if
     * `Deno.desktop.windowCapabilities().childWindow` is `false`. Creation
     * time only. */
    parent?: BrowserWindow | number;
    /** Minimum size, applied with {@linkcode BrowserWindow.setMinimumSize}.
     * `0` (the default) is no limit. */
    minWidth?: number;
    minHeight?: number;
    /** Maximum size, applied with {@linkcode BrowserWindow.setMaximumSize}.
     * `0` (the default) is no limit. */
    maxWidth?: number;
    maxHeight?: number;
    /** Open in fullscreen ({@linkcode BrowserWindow.setFullScreen}).
     *
     * @default {false} */
    fullscreen?: boolean;
    /** See {@linkcode BrowserWindow.setTitleBarStyle}. */
    titleBarStyle?: TitleBarStyle;
    /** See {@linkcode BrowserWindow.setTitleVisibility}. */
    titleVisibility?: TitleVisibility;
    /** See {@linkcode BrowserWindow.setToolbarStyle}. */
    toolbarStyle?: ToolbarStyle;
    /** See {@linkcode BrowserWindow.setWindowButtonPosition}. */
    trafficLightPosition?: WindowButtonPosition;
    /** See {@linkcode BrowserWindow.setVibrancy}. */
    vibrancy?: VibrancyMaterial;
    /** See {@linkcode BrowserWindow.setBackgroundMaterial}. */
    backgroundMaterial?: BackgroundMaterial;
  }

  /** A rectangle in screen space: the {@linkcode BrowserWindow.getPosition}
   * coordinates of this backend (points / DIP on macOS, Linux and CEF;
   * physical pixels with the Windows WebView2 backend). */
  export interface Rectangle {
    x: number;
    y: number;
    width: number;
    height: number;
  }

  /** A display, from {@linkcode Deno.desktop.screens}. */
  export interface Screen {
    /** Identifies the display while it stays connected (not across a
     * reconnect or a restart). */
    id: number;
    /** The whole display. */
    bounds: Rectangle;
    /** The display minus the menu bar, Dock, taskbar and panels. */
    workArea: Rectangle;
    /** Physical pixels per CSS pixel on this display (what
     * {@linkcode BrowserWindow.devicePixelRatio} reports for a window on it). */
    scaleFactor: number;
    /** The primary display (macOS: the one with the menu bar). */
    isPrimary: boolean;
  }

  /** `"hidden"`: a transparent title bar, the page drawn under it, the
   * system buttons on top. `"hiddenInset"`: the same with the macOS traffic
   * lights inset. */
  export type TitleBarStyle = "default" | "hidden" | "hiddenInset";

  /** `"hidden"`: the title bar draws no title text but keeps its buttons
   * and drag area; the window's title still names it in the Dock / taskbar,
   * the Window menu, Mission Control and alt-tab. */
  export type TitleVisibility = "visible" | "hidden";

  /** How an (empty) toolbar lays the macOS title bar out: `"unified"` one
   * tall bar with the title left-aligned (Finder, Safari),
   * `"unifiedCompact"` the same shorter, `"expanded"` the title on its own
   * row; `"automatic"` no toolbar. */
  export type ToolbarStyle =
    | "automatic"
    | "unified"
    | "unifiedCompact"
    | "expanded";

  /** Where the macOS traffic lights go: the close button's top-left corner,
   * in points from the window's top-left. */
  export interface WindowButtonPosition {
    x: number;
    y: number;
  }

  /** Windows 11 backdrops: `"mica"`, `"acrylic"`, `"tabbed"` (Mica Alt);
   * `"blur"`: the compositor blurs behind the window (KWin's blur on KDE
   * Plasma, where `"acrylic"` is the same blur). */
  export type BackgroundMaterial =
    | "none"
    | "mica"
    | "acrylic"
    | "tabbed"
    | "blur";

  /** macOS vibrancy materials (NSVisualEffectMaterial). */
  export type VibrancyMaterial =
    | "titlebar"
    | "selection"
    | "menu"
    | "popover"
    | "sidebar"
    | "header"
    | "sheet"
    | "window"
    | "hud"
    | "fullscreen-ui"
    | "tooltip"
    | "content"
    | "under-window"
    | "under-page";

  /** When macOS vibrancy blurs (NSVisualEffectState): `"followsWindow"` (the
   * default) only while the window is key, so a window that never becomes
   * key (`noActivate: true`) shows the flat inactive material;
   * `"active"` always; `"inactive"` never. */
  export type VibrancyState = "active" | "inactive" | "followsWindow";

  /** The options of {@linkcode BrowserWindow.setVibrancy} and
   * {@linkcode BrowserWindow.setBackgroundMaterial}. A call replaces the
   * window's whole backdrop setup, so an option left out undoes an earlier
   * call's. */
  export interface BackdropOptions {
    /** When the backdrop blurs: macOS vibrancy and Windows Acrylic (see
     * {@linkcode Deno.desktop.WindowCapabilities.vibrancyState}). */
    state?: VibrancyState;
    /** Alias for {@linkcode state}. */
    vibrancyState?: VibrancyState;
    /** Round the window's corners to this many CSS pixels (0: square); left
     * out, the OS's own corners. A finite number, 0 or more (else a
     * `TypeError`); one larger than half the window's shorter side is
     * clamped to it. macOS vibrancy: exact, the backdrop and the page both
     * (see {@linkcode Deno.desktop.WindowCapabilities.vibrancyCornerRadius});
     * Windows 11: DWM's square (0), small (under 6) or round corners. */
    cornerRadius?: number;
  }

  interface BrowserWindowObject {
    [key: string]: BrowserWindowValue;
  }

  type BrowserWindowValue =
    | null
    | boolean
    | number
    | string
    | BrowserWindowObject
    | BrowserWindowValue[]
    | Uint8Array;

  /** The leaf types that survive the trip across the webview boundary. */
  type BrowserWindowLeaf =
    | null
    | undefined
    | void
    | boolean
    | number
    | string
    | Uint8Array;

  /** Maps `T` to itself if every value it can hold survives the trip across
   * the webview boundary, and to `never` at the first member that does not.
   * `T` is serializable when `[T] extends [BrowserWindowSerializable<T>]`.
   *
   * This is a structural walk rather than a plain union because TypeScript
   * never gives an `interface` an implicit index signature: a union arm of
   * `{ [key: string]: unknown }` would reject every user-declared interface,
   * including `Deno.FileInfo`. Recursing through properties instead accepts
   * interfaces, and rejects the values that silently serialize to `{}` —
   * `Date`, `Map`, `Set`, class instances with methods, and functions.
   *
   * `unknown extends T` holds only for `unknown` and `any`. Both are let
   * through: nothing can be proven about them, and rejecting them would
   * break `Record<string, unknown>` payloads.
   *
   * `undefined` (and optional) properties are dropped during serialization,
   * and a handler that returns nothing resolves as `null` in the webview. */
  type BrowserWindowSerializable<T> = unknown extends T ? T
    : T extends BrowserWindowLeaf ? T
    : T extends (...args: any[]) => any ? never
    : T extends readonly (infer U)[] ? readonly BrowserWindowSerializable<U>[]
    : T extends object ? { [K in keyof T]: BrowserWindowSerializable<T[K]> }
    : never;

  /** The default bindings type: any set of async handlers.
   *
   * Handler parameters are `any[]` because the webview may call a binding
   * with arbitrary arguments — nothing checks them at runtime. Supply an
   * explicit type argument to {@linkcode BrowserWindow} to have the
   * arguments of {@linkcode BrowserWindow.bind} handlers checked and
   * inferred. Handler return values are checked either way. */
  export type WindowBindings = Record<
    string,
    (this: BrowserWindow, ...args: any[]) => Promise<unknown>
  >;

  /** Intersected with a handler's own type to reject non-serializable return
   * values at the call site of {@linkcode BrowserWindow.bind}.
   *
   * The check lives here, in parameter position, rather than as an
   * `R extends BrowserWindowSerializable<R>` type-parameter constraint,
   * because a type parameter constrained by a conditional type over itself
   * is circular (TS2313). Intersecting the string makes the mismatch print
   * the reason. */
  type BrowserWindowSerializableCheck<F> = F extends
    (...args: any[]) => Promise<infer P>
    ? [P] extends [BrowserWindowSerializable<P>] ? unknown
    : "binding handler must resolve with a serializable value"
    : unknown;

  /** Constrains T to a record of async binding functions taking and
   * resolving with serializable values.
   *
   * Each handler is validated and then passed through unchanged, so that
   * {@linkcode BrowserWindow.bind} keeps the caller's own parameter types.
   * Replacing `T[K]` with a common supertype here would instead force every
   * handler's parameters to be checked contravariantly against that
   * supertype, rejecting any handler that narrows them. */
  type ValidBindings<T> = {
    [K in keyof T]: T[K] extends (...args: infer A) => Promise<infer P>
      ? [A, P] extends
        [BrowserWindowSerializable<A>, BrowserWindowSerializable<P>] ? T[K]
      : never
      : never;
  };

  export type MenuItem =
    | {
      item: {
        label: string;
        id?: string;
        /** A keyboard shortcut in the {@linkcode Deno.desktop.shortcuts}
         * syntax (`"CommandOrControl+Shift+K"`). In the application menu it
         * fires the item while the window has the focus, on every OS; in a
         * context menu it is only shown. One that doesn't parse is ignored.
         */
        accelerator?: string;
        enabled: boolean;
        /** Show a checkmark next to the item. Supported on all
         * platforms. Defaults to `false`. */
        checked?: boolean;
        /** PNG-encoded image bytes shown next to the label, like
         * {@linkcode Tray.setIcon}. Shown on macOS, Windows and Linux
         * (WebKitGTK); not in the CEF backend's application menu on Windows
         * and Linux, nor its Linux context menus (see
         * {@linkcode Deno.desktop.menuCapabilities}). On macOS a monochrome
         * black+alpha PNG is rendered as a template image, tinting to white
         * when the item is highlighted. */
        icon?: Uint8Array;
        /** Tooltip shown when hovering over the item: macOS and Linux
         * (WebKitGTK). */
        tooltip?: string;
        /** An action that deletes or discards: drawn in red on macOS,
         * Linux (WebKitGTK) and the CEF backend's Views menus; Windows' Win32
         * menus draw it as a normal item (see
         * {@linkcode Deno.desktop.menuCapabilities}). */
        destructive?: boolean;
      };
    }
    | {
      submenu: {
        label: string;
        items: MenuItem[];
      };
    }
    | "separator"
    | {
      role: {
        role: string;
      };
    };

  interface BrowserWindowResizeDetail {
    width: number;
    height: number;
  }

  interface BrowserWindowMoveDetail {
    x: number;
    y: number;
  }

  interface MenuClickDetail {
    id: string;
  }

  /** Detail of a {@linkcode BrowserWindow} `dragenter`, `dragover`,
   * `dragleave` or `drop` event: files dragged over, or dropped on, the
   * window.
   *
   * @category Desktop
   * @experimental */
  export interface BrowserWindowFileDropDetail {
    /** The files' absolute native paths. Always set for `drop`; `null` for
     * `dragleave`, and for `dragenter` / `dragover` where the engine reveals
     * the paths only on the drop (WebView2 on Windows; see
     * `Deno.desktop.windowCapabilities().fileDropEnterPaths`). */
    readonly paths: readonly string[] | null;
    /** How many files are dragged (0 for `dragleave`). */
    readonly count: number;
    /** The pointer in the window's content area, in CSS pixels (the
     * `clientX` / `clientY` space of the page). The Winit backend has no drag
     * position: there it is the last pointer position seen in the window. */
    readonly x: number;
    readonly y: number;
  }

  /** What {@linkcode BrowserWindow.startDrag} drags.
   *
   * @category Desktop
   * @experimental */
  export interface BrowserWindowDragItem {
    /** Absolute paths of existing files or directories (1 to 4096). */
    files: string[];
    /** PNG bytes shown under the pointer; by default the OS's file icon. */
    icon?: Uint8Array;
  }

  interface BrowserWindowEventMap {
    keydown: KeyboardEvent;
    keyup: KeyboardEvent;
    mousedown: MouseEvent;
    mouseup: MouseEvent;
    click: MouseEvent;
    dblclick: MouseEvent;
    mousemove: MouseEvent;
    mouseenter: MouseEvent;
    mouseleave: MouseEvent;
    wheel: WheelEvent;
    focus: FocusEvent;
    blur: FocusEvent;

    // non-standard events
    resize: CustomEvent<BrowserWindowResizeDetail>;
    move: CustomEvent<BrowserWindowMoveDetail>;
    /** Fires after a navigation finishes loading. */
    load: Event;
    /** The user asked to close the window (its close button, Alt+F4, the
     * window manager) or {@linkcode Deno.desktop.quit} is closing it.
     * Cancelable: `preventDefault()` keeps the window open; close it later
     * with {@linkcode BrowserWindow.close}, which closes it without another
     * `close` event. Answer synchronously: if the runtime does not get an
     * answer within 5 seconds (its event loop is blocked or gone), the window
     * closes anyway. Time spent in a synchronous `confirm()` / `alert()` /
     * `prompt()` does not count, so the usual pattern works however long the
     * user takes:
     *
     * ```ts
     * win.addEventListener("close", (e) => {
     *   if (unsaved && !confirm("Discard your changes?")) e.preventDefault();
     * });
     * ```
     *
     * To ask asynchronously (a dialog of your own), `preventDefault()` first
     * and call {@linkcode BrowserWindow.close} once the answer is yes.
     *
     * A window with a WebGPU surface ({@linkcode BrowserWindow.getNativeWindow})
     * is hidden instead of destroyed, however it is closed: the surface holds
     * its native handles. It counts as closed (and the app quits when it was
     * the last window and {@linkcode Deno.desktop.quitOnLastWindowClosed} is
     * on). Not fired by {@linkcode BrowserWindow.close}. */
    close: Event;
    /** The window was maximized (zoomed on macOS). */
    maximize: Event;
    unmaximize: Event;
    minimize: Event;
    /** The window came back from minimized. */
    restore: Event;
    enterfullscreen: Event;
    leavefullscreen: Event;
    /** Files are dragged into the window. The page keeps getting its own
     * DOM `dragenter` (with `File` objects, never paths); this event is
     * where the native paths are. */
    dragenter: CustomEvent<BrowserWindowFileDropDetail>;
    /** The files moved over the window (Winit: never fired). */
    dragover: CustomEvent<BrowserWindowFileDropDetail>;
    /** The drag left the window or was cancelled. */
    dragleave: CustomEvent<BrowserWindowFileDropDetail>;
    /** Files were dropped on the window: `detail.paths` are their absolute
     * native paths. The window accepts every file drag (the cursor shows a
     * copy) so the drop reaches the app even where the page doesn't handle
     * it; what the page does with its own DOM `drop` is unchanged. On Linux
     * (WebKitGTK) a page that refuses file drops (`dropEffect = "none"`)
     * also hides them from this event. */
    drop: CustomEvent<BrowserWindowFileDropDetail>;
    menuclick: CustomEvent<MenuClickDetail>;
    contextmenuclick: CustomEvent<MenuClickDetail>;
    /** The context menu {@linkcode BrowserWindow.showContextMenu} opened
     * closed: `detail.id` is the chosen item's id, or `null` when it was
     * dismissed. Fires after its `"contextmenuclick"`. */
    contextmenuclose: CustomEvent<{ id: string | null }>;
    /** Cancelable: the window's top-level frame is about to navigate (a
     * link, a script, a form, a server redirect), before the navigation
     * guard decides whether it loads here, opens in the browser or is
     * dropped. Dispatched synchronously; a listener decides before it
     * returns. `preventDefault()` refuses it (nothing loads, nothing opens
     * in the browser); `detail.allow()` loads it in the window although the
     * guard would refuse it; otherwise the guard decides. Not fired for the
     * runtime's own navigation, back / forward, reloads, sub-frames or
     * popups. While any window listens, a backend that can't hold a
     * navigation (CEF, WebView2) cancels it and starts it again by URL once
     * it may load, as a new history entry. Those backends never hold a
     * non-GET navigation (a form POST): it is not reported, and the guard
     * decides it at once, so it keeps its method and body. (Started again,
     * it would carry its body on the window's own authority, whatever frame
     * submitted it, and WebView2 can only start a GET.) WebView2 reports no
     * method: a navigation whose request carries `Content-Type` or `Origin`
     * is taken as non-GET. See
     * {@linkcode Deno.desktop.navigationEvents}. */
    willnavigate: CustomEvent<WillNavigateDetail>;
    /** **denext extension** (Brainwires/deno, not upstream Deno): an event
     * of the window's native tree ({@linkcode BrowserWindow.nativeTree}).
     * `detail` is the backend's JSON text, one object
     * `{"node": id, "type": ...}` (`press`, `layout`, `scroll`, `changeText`,
     * …), for the renderer to parse. Fires only on a backend with a native
     * tree (`gpui`), for the nodes and event kinds the batches subscribed
     * to. */
    nativetree: CustomEvent<string>;
  }

  /** **denext extension** (Brainwires/deno, not upstream Deno): a window's
   * native tree, a retained tree of native primitives (View, Text, Image,
   * ScrollView, TextInput, Pressable) that a renderer mutates in batches,
   * in place of a web page. Only the `gpui` backend has one
   * ({@linkcode Deno.desktop.WindowCapabilities.nativeTree}). */
  interface BrowserWindowNativeTree {
    /** Apply one batch (the "NTB1" format) to the window's tree. The backend
     * copies it and applies it whole on its UI thread before the next frame;
     * a window's batches apply in commit order. Throws
     * `Deno.errors.NotSupported` where the backend has no native tree, a
     * `TypeError` for a malformed batch (none of it is applied; the tree
     * stays at the last good state) and `Deno.errors.BadResource` once the
     * window is closed. */
    commit(batch: Uint8Array): void;
  }

  /** Detail of a {@linkcode BrowserWindow} `"willnavigate"` event. */
  interface WillNavigateDetail {
    /** Where the window is going. */
    url: string;
    /** The URL of the document that started it, when the engine says. */
    initiator?: string;
    /** How it started. */
    kind: "link" | "script" | "redirect" | "window-open" | "other";
    /** Load it in the window, even where the navigation guard would refuse
     * it. A `preventDefault()` wins. */
    allow(): void;
  }

  type BrowserWindowEventHandlers = {
    [K in keyof BrowserWindowEventMap as `on${K}`]:
      | ((this: BrowserWindow, ev: BrowserWindowEventMap[K]) => any)
      | null;
  };

  export interface BrowserWindow<T extends ValidBindings<T> = WindowBindings>
    extends BrowserWindowEventHandlers {}

  export class BrowserWindow<
    T extends ValidBindings<T> = WindowBindings,
  > extends EventTarget {
    /** The first `new BrowserWindow()` takes over the window the app started
     * with (the one `desktop.initialWindow` configures and the runtime loads
     * the app into) when the creation-time options it asks for
     * (`frameless`, `noActivate`, `transparent`, `transparentTitlebar`,
     * `overlay`, `backgroundThrottling`) agree with that window's; options
     * left unset keep the
     * `initialWindow` values, and only the `width` / `height` given resize
     * it. Any other window, a tray panel created first included, is a new
     * window with the option defaults (800x600, framed). Only in the main
     * scope of a desktop app: a worker has no `BrowserWindow` (constructing
     * one throws `NotSupported`). Strings passed to a window (title, URL,
     * script, binding names, menus) must not contain a NUL character
     * (`TypeError`). */
    constructor(options?: BrowserWindowOptions);

    readonly windowId: number;

    /** Expose `fn` to the webview under `name`.
     *
     * The resolved value must be serializable; see
     * {@linkcode BrowserWindowSerializable}. This is checked even when `T` is
     * left to its default, so returning e.g. a `Date` is a type error rather
     * than an empty object at runtime.
     *
     * Only the app's own documents may call it: a page at the app origin
     * (`DENO_DESKTOP_APP_ORIGIN`), or a development run's dev server. A call
     * from any other document the window shows (a remote site the app
     * navigated to, an identity provider) is rejected before `fn` runs,
     * unless `options.origins` lists its origin (`"*"`: any document). */
    bind<N extends keyof T, F extends T[N]>(
      name: N,
      fn: F & BrowserWindowSerializableCheck<F>,
      options?: BrowserWindowBindOptions & { withCaller?: false },
    ): void;
    /** With `withCaller: true`, `fn` gets the calling document first. */
    bind<N extends keyof T>(
      name: N,
      // deno-lint-ignore no-explicit-any
      fn: (caller: BrowserWindowBindCaller, ...args: any[]) => unknown,
      options: BrowserWindowBindOptions & { withCaller: true },
    ): void;
    unbind<N extends keyof T>(name: N): void;
    /** @throws {BrowserWindowValue} */
    executeJs(script: string): Promise<BrowserWindowValue>;

    setTitle(title: string): void;

    getSize(): [number, number];
    setSize(width: number, height: number): void;
    /** Viewport width in CSS pixels, like
     * [`window.innerWidth`](https://developer.mozilla.org/docs/Web/API/Window/innerWidth).
     * Same as the first element of {@linkcode BrowserWindow.getSize}. */
    readonly innerWidth: number;
    /** Viewport height in CSS pixels, like
     * [`window.innerHeight`](https://developer.mozilla.org/docs/Web/API/Window/innerHeight).
     * Same as the second element of {@linkcode BrowserWindow.getSize}. */
    readonly innerHeight: number;
    /** Chrome-inclusive width in CSS pixels, like
     * [`window.outerWidth`](https://developer.mozilla.org/docs/Web/API/Window/outerWidth).
     * A frameless window matches {@linkcode BrowserWindow.innerWidth}. */
    readonly outerWidth: number;
    /** Chrome-inclusive height in CSS pixels, like
     * [`window.outerHeight`](https://developer.mozilla.org/docs/Web/API/Window/outerHeight).
     * A frameless window matches {@linkcode BrowserWindow.innerHeight}. */
    readonly outerHeight: number;

    /** Physical pixels per CSS pixel for this window, like
     * [`window.devicePixelRatio`](https://developer.mozilla.org/docs/Web/API/Window/devicePixelRatio).
     * Updates when the window moves to a display with a different scale.
     * Observe that with {@linkcode BrowserWindow.matchMedia}, not
     * {@linkcode BrowserWindowEventMap.resize}. */
    readonly devicePixelRatio: number;

    /** [`window.matchMedia`](https://developer.mozilla.org/docs/Web/API/Window/matchMedia)
     * for this window. `change` fires when a move or resize crosses the
     * query, including a move onto a display with a different
     * {@linkcode BrowserWindow.devicePixelRatio}. Understands `width`,
     * `height`, `aspect-ratio`, `orientation`, `resolution`, and
     * `-webkit-device-pixel-ratio` / `device-pixel-ratio`, including
     * Media Queries Level 4 range syntax. */
    matchMedia(query: string): MediaQueryList;

    getPosition(): [number, number];
    setPosition(x: number, y: number): void;
    /** Frame origin in screen CSS pixels, like
     * [`window.screenX`](https://developer.mozilla.org/docs/Web/API/Window/screenX).
     * Same as the first element of {@linkcode BrowserWindow.getPosition}.
     * Not {@linkcode MouseEvent.screenX} — that is
     * {@linkcode BrowserWindow.getInnerPosition}`()[0] + clientX`. */
    readonly screenX: number;
    /** Frame origin in screen CSS pixels, like
     * [`window.screenY`](https://developer.mozilla.org/docs/Web/API/Window/screenY).
     * Same as the second element of {@linkcode BrowserWindow.getPosition}.
     * Not {@linkcode MouseEvent.screenY} — that is
     * {@linkcode BrowserWindow.getInnerPosition}`()[1] + clientY`. */
    readonly screenY: number;
    /** Alias of {@linkcode BrowserWindow.screenX}, like
     * [`window.screenLeft`](https://developer.mozilla.org/docs/Web/API/Window/screenLeft). */
    readonly screenLeft: number;
    /** Alias of {@linkcode BrowserWindow.screenY}, like
     * [`window.screenTop`](https://developer.mozilla.org/docs/Web/API/Window/screenTop). */
    readonly screenTop: number;
    /** Top-left of the content view in screen CSS pixels. Differs from
     * {@linkcode BrowserWindow.getPosition} by the title-bar height, so
     * `getInnerPosition()[1] + clientY` is `MouseEvent.screenY`. */
    getInnerPosition(): [number, number];

    isResizable(): boolean;
    setResizable(resizable: boolean): void;

    isAlwaysOnTop(): boolean;
    /** Keep the window above others. `level` (Electron's names) picks how
     * high: `"floating"` (the default), `"status"`, `"pop-up-menu"` or
     * `"screen-saver"`; `"normal"` is not on top. macOS has every level
     * (`windowCapabilities().alwaysOnTopLevels`); Windows and Linux one
     * floating level for all of them. */
    setAlwaysOnTop(alwaysOnTop: boolean, level?: WindowLevel): void;

    /** Let mouse input through the window to whatever is beneath it
     * (Electron's `setIgnoreMouseEvents`). With `forward`, mouse moves still
     * reach the window's `mousemove` listeners (macOS;
     * `windowCapabilities().clickThroughForward`). Keyboard input is
     * unaffected. A window that ignores the mouse can't be clicked back:
     * keep a tray, a shortcut or a hit region as the way back. */
    setIgnoreMouseEvents(
      ignore: boolean,
      options?: { forward?: boolean },
    ): void;

    /** Only these rectangles (window content coordinates, CSS pixels) take
     * the mouse; a click anywhere else reaches the window beneath. `null`
     * removes the region (the whole window takes input). Pass the page's
     * `getBoundingClientRect()`s and update them when they move.
     * {@linkcode setIgnoreMouseEvents} wins while on.
     * `windowCapabilities().hitRegion`. */
    setHitRegion(
      rects: { x: number; y: number; width: number; height: number }[] | null,
    ): void;

    /** Show the window on every Space / virtual desktop, and with
     * `visibleOnFullScreen` over other apps' full-screen windows (macOS; at a
     * `"status"` level or above). Returns whether it applied
     * (`windowCapabilities().visibleOnAllWorkspaces`). */
    setVisibleOnAllWorkspaces(
      visible: boolean,
      options?: { visibleOnFullScreen?: boolean },
    ): boolean;

    /** Keep the window off the taskbar (Windows) / task list (Linux X11).
     * Returns whether it applied (`windowCapabilities().skipTaskbar`); macOS
     * has no per-window entry: see {@linkcode Dock.setActivationPolicy}. */
    setSkipTaskbar(skip: boolean): boolean;

    /** Get the window's overall opacity, a uniform factor in the range `0`–`1`
     * where `1` is fully opaque. */
    getOpacity(): number;
    /** Set the window's overall opacity, a uniform factor in the range `0`–`1`
     * where `1` is fully opaque (the default) and `0` is fully transparent.
     * Fades the entire window — web content and native chrome alike — like CSS
     * `opacity`. Out-of-range values are clamped. No-op on backends without
     * opacity support. */
    setOpacity(opacity: number): void;

    isClosed(): boolean;
    /** Close the window, without a `close` event (the way to finish a close
     * that a `close` listener canceled). */
    close(): void;

    /** Maximize the window (zoom on macOS). Like the other state methods it
     * may complete asynchronously while the OS animates the change; the
     * `maximize` event fires once it took effect. No-op where
     * `Deno.desktop.windowCapabilities().state` is false. */
    maximize(): void;
    unmaximize(): void;
    isMaximized(): boolean;
    minimize(): void;
    /** Un-minimize: back to the state the window had before it was
     * minimized. */
    restore(): void;
    isMinimized(): boolean;
    setFullScreen(flag: boolean): void;
    isFullScreen(): boolean;

    /** Limit how small the window can get, in {@linkcode setSize} units
     * (`0` = no limit on that axis). The OS enforces it while the user
     * resizes, {@linkcode setSize} clamps to it, and a smaller window grows
     * to it. */
    setMinimumSize(width: number, height: number): void;
    getMinimumSize(): [number, number];
    /** Limit how large the window can get (`0` = no limit). */
    setMaximumSize(width: number, height: number): void;
    getMaximumSize(): [number, number];

    /** The outer frame: {@linkcode getPosition} and
     * {@linkcode outerWidth} / {@linkcode outerHeight}. */
    getBounds(): Rectangle;
    /** Move and / or resize the outer frame; missing fields keep their
     * value. A rectangle that would leave the window unreachable (on a
     * display that is gone, or less than a 64x32 corner on any work area)
     * is moved to the primary display, shrunk to fit and centered. The same
     * rule applies to {@linkcode setPosition} and the constructor's `x` /
     * `y`.
     *
     * To reopen a window where the user left it, save
     * {@linkcode getNormalBounds} (and {@linkcode isMaximized} /
     * {@linkcode isFullScreen}) when it closes, then on the next launch call
     * `setBounds(saved)` and `maximize()` / `setFullScreen(true)` as needed. */
    setBounds(bounds: Partial<Rectangle>): void;
    /** The page area: {@linkcode getInnerPosition} and {@linkcode getSize}. */
    getContentBounds(): Rectangle;
    /** Like {@linkcode getBounds}, for the bounds the window returns to when
     * it leaves the maximized, minimized or fullscreen state (the current
     * bounds for a normal window). This is what to persist. */
    getNormalBounds(): Rectangle;
    /** The display the window is on (the one it overlaps most), or `null`. */
    getScreen(): Screen | null;

    /** Drag files out of the window to another app or the desktop, as a
     * copy (Electron's `webContents.startDrag`). The OS runs the drag from
     * the pointer, so call it while the left mouse button is held: from the
     * page's `dragstart` (call `preventDefault()` there and ask the app to
     * start this one) or from a `mousedown` followed by a move.
     *
     * Resolves `"dropped"` when a target took the files, `"cancelled"` when
     * the user pressed Escape or dropped where nothing took them, and
     * `"failed"` when the drag never started: no left button held, another
     * drag running, a path that is not an existing absolute path, or no
     * drag-out on this backend
     * (`Deno.desktop.windowCapabilities().fileDragOut`: none on Winit, and
     * CEF on Linux needs an X11 display). Rejects with a `TypeError` for a
     * wrong argument, and with `Deno.errors.NotCapable` unless every path is
     * readable (`--allow-read`): the drag hands the files to another app.
     *
     * - macOS: `beginDraggingSessionWithItems` (an `NSURL` per file).
     * - Windows: `DoDragDrop` with a `CF_HDROP` data object.
     * - Linux: a GTK drag source offering `text/uri-list`.
     *
     * @experimental */
    startDrag(
      item: BrowserWindowDragItem,
    ): Promise<"dropped" | "cancelled" | "failed">;

    /** Show the OS share sheet over this window for `data` (at least one of
     * `text`, `url` or `files`), like the Web Share API. Resolves with how it
     * ended:
     *
     * - `"completed"`: a target was chosen (`target`: its name, where the OS
     *   says);
     * - `"shown"`: the sheet opened, and this OS reports nothing more;
     * - `"cancelled"`, `"not_supported"` (Linux has no share sheet),
     *   `"failed"` (`reason`).
     *
     * - macOS: `NSSharingServicePicker`, anchored at `x`/`y` (the window's
     *   DIPs; by default its middle).
     * - Windows: `DataTransferManager` for the window; files go as their
     *   paths in the text.
     *
     * Rejects with a `TypeError` for a wrong argument, and with
     * `Deno.errors.NotCapable` unless every file is readable
     * (`--allow-read`): sharing hands the files to another app.
     *
     * @experimental */
    share(data: {
      title?: string;
      text?: string;
      url?: string;
      files?: string[];
      x?: number;
      y?: number;
    }): Promise<{
      outcome: "completed" | "shown" | "cancelled" | "not_supported" | "failed";
      target?: string;
      reason?: string;
    }>;

    /** Change the title bar style. Returns `false` (and changes nothing)
     * where the backend can't: only macOS has title bar styles. */
    setTitleBarStyle(style: TitleBarStyle): boolean;
    /** Hide (or show again) the title text while the native title bar, its
     * buttons and its drag area stay. Returns `false` (and changes nothing)
     * where unsupported (see `windowCapabilities().titleVisibility`): a
     * frameless window, Linux under a window manager's decorations (only a
     * title bar GTK draws itself can hide its title), the CEF backend on
     * Linux. Under the `"hidden"` / `"hiddenInset"` title bar styles the
     * title is never drawn; the choice applies again under `"default"`. */
    setTitleVisibility(visibility: TitleVisibility): boolean;
    /** Lay the macOS title bar out with an empty toolbar in this style
     * (macOS 11+; `"automatic"` removes it). Under `"hiddenInset"` it sets
     * the inset toolbar's style. Returns `false` (and changes nothing) under
     * the `"hidden"` title bar style for anything but `"automatic"` (use
     * `"hiddenInset"`), and where unsupported (other OSes; see
     * `windowCapabilities().toolbarStyle`). While it is not `"automatic"`,
     * `setTitleBarStyle("hidden")` returns `false`. */
    setToolbarStyle(style: ToolbarStyle): boolean;
    /** **denext extension** (Brainwires/deno, not upstream Deno): the
     * window's native tree (the same object each time). Its events are the
     * window's `"nativetree"` events. Check
     * `Deno.desktop.windowCapabilities().nativeTree` before committing:
     * every backend but `gpui` throws `NotSupported`. Absent on runtimes
     * without it ({@linkcode Deno.desktop.nativeTree}). */
    readonly nativeTree: BrowserWindowNativeTree;
    /** Show an http(s) page in a native child view of this window, above
     * its page at `options.bounds` (see {@linkcode WebView}). Throws a
     * {@linkcode WebViewError}: `unsupported` (no engine here, see
     * {@linkcode Deno.desktop.webViewCapabilities}), `not_allowed_url`,
     * `limit` (32 views in one window), `closed` (the window is closed),
     * `invalid` (bad options), `failed`. */
    createWebView(options: WebViewOptions): WebView;
    /** Move the macOS traffic lights (Electron's `setWindowButtonPosition` /
     * `trafficLightPosition`); `null` puts them back. Kept across resizes
     * and fullscreen. Returns `false` where unsupported. */
    setWindowButtonPosition(position: WindowButtonPosition | null): boolean;
    /** Put a Windows 11 backdrop (Mica, Acrylic, tabbed Mica) or, on KDE
     * Plasma, KWin's blur (`"blur"`, or `"acrylic"`) behind the page; it
     * shows where the page's background is transparent. Returns `false`
     * (and changes nothing) where unsupported: other OSes and desktops,
     * Windows before 11 (Acrylic and tabbed need 22H2), and the CEF backend.
     * {@linkcode Deno.desktop.windowCapabilities} says which work. */
    setBackgroundMaterial(
      material: BackgroundMaterial,
      options?: BackdropOptions,
    ): boolean;
    /** Put macOS vibrancy (an NSVisualEffectView) behind the page; it shows
     * where the page's background is transparent. `null` removes it. Returns
     * `false` where unsupported: other OSes and the CEF backend.
     * `options.state: "active"` blurs a window that is not key (an overlay);
     * `options.cornerRadius` rounds the backdrop and the page. Options the
     * backend can't honour are ignored (see
     * {@linkcode Deno.desktop.WindowCapabilities.vibrancyState}). */
    setVibrancy(
      material: VibrancyMaterial | null,
      options?: BackdropOptions,
    ): boolean;

    isVisible(): boolean;
    show(): void;
    /** Show this window without activating the application or stealing keyboard
     * focus. Where {@linkcode Deno.desktop.WindowCapabilities.showInactive}. */
    showInactive(): void;
    hide(): void;
    focus(): void;
    navigate(url: string): void;
    /** Initiate a programmatic download of an `http:` / `https:` URL through
     * this window's download pipeline. Throws a {@linkcode WebViewError} on
     * refusal (`closed`, `invalid`, `not_allowed_url`, `unsupported`). */
    downloadURL(url: string, options?: Record<string, unknown>): void;
    /** Open a DevTools window.
     *
     * By default both targets are shown. Pass an options object to
     * select which targets to inspect. At least one must be `true`.
     */
    openDevtools(options?: OpenDevtoolsOptions): void;
    /** Close this window's DevTools (opened with {@linkcode openDevtools} or
     * by the user). */
    closeDevtools(): void;
    /** Open this window's DevTools if they are closed, else close them. */
    toggleDevtools(options?: OpenDevtoolsOptions): void;
    /** Whether this window's DevTools are open.
     *
     * On Windows (WebView2), DevTools the user opened with F12 or the
     * context menu count only while the app has a single window; with
     * several, only those opened through {@linkcode openDevtools}. */
    isDevtoolsOpen(): boolean;
    /** Whether this window's engine lets DevTools open, read back from the
     * engine: false when the app launched with DevTools turned off (see
     * {@linkcode Deno.desktop.devtools}). */
    isDevtoolsEnabled(): boolean;
    reload(): void;

    setApplicationMenu(menu: MenuItem[]): void;
    /** This window's application menu, read back from the native menu
     * objects (for self-tests): what {@linkcode setApplicationMenu} ended
     * up as, with the items the OS or the runtime added (on macOS the menu
     * the bar shows while this window is key). `null` with no menu, once
     * closed, and where `Deno.desktop.menuCapabilities().snapshot` is
     * `false`. */
    getApplicationMenu(): MenuSnapshotItem[] | null;
    /** Pop up a context menu inside this window.
     *
     * `x` and `y` are window-relative CSS pixels with a top-left origin — the
     * same space as a DOM mouse event's `clientX` / `clientY`, so those can be
     * forwarded unchanged:
     *
     * ```ts
     * win.addEventListener("mousedown", (e) => {
     *   if (e.button === 2) win.showContextMenu(e.clientX, e.clientY, menu);
     * });
     * ```
     *
     * The platform may shift the menu to keep it on screen when it does not
     * fit below or to the right of that point.
     *
     * Resolves once the menu closed, with the chosen item's id, or `null`
     * when it was dismissed (Escape, a click outside); a
     * `"contextmenuclose"` event fires then too. It never blocks the app.
     * Where the backend can't report the close
     * ({@linkcode Deno.desktop.MenuCapabilities.contextClosed} false) it
     * resolves with `null` at once.
     *
     * Items' `accelerator`s are shown but not bound in a context menu. In
     * the application menu ({@linkcode BrowserWindow.setApplicationMenu})
     * they fire their items from the keyboard while the window has the focus,
     * on every OS: the syntax of {@linkcode Deno.desktop.shortcuts}
     * (`"CommandOrControl+Shift+K"`), an accelerator that doesn't parse is
     * ignored.
     */
    showContextMenu(
      x: number,
      y: number,
      menu: MenuItem[],
    ): Promise<string | null>;

    getNativeWindow(): Deno.UnsafeWindowSurface;

    addEventListener<K extends keyof BrowserWindowEventMap>(
      type: K,
      listener: (this: BrowserWindow, ev: BrowserWindowEventMap[K]) => any,
      options?: boolean | AddEventListenerOptions,
    ): void;
    addEventListener(
      type: string,
      listener: EventListenerOrEventListenerObject,
      options?: boolean | AddEventListenerOptions,
    ): void;
    removeEventListener<K extends keyof BrowserWindowEventMap>(
      type: K,
      listener: (this: BrowserWindow, ev: BrowserWindowEventMap[K]) => any,
      options?: boolean | EventListenerOptions,
    ): void;
    removeEventListener(
      type: string,
      listener: EventListenerOrEventListenerObject,
      options?: boolean | EventListenerOptions,
    ): void;
  }

  interface DockReopenDetail {
    hasVisibleWindows: boolean;
  }

  interface DockEventMap {
    menuclick: CustomEvent<MenuClickDetail>;
    reopen: CustomEvent<DockReopenDetail>;
  }

  type DockEventHandlers = {
    [K in keyof DockEventMap as `on${K}`]:
      | ((this: Dock, ev: DockEventMap[K]) => any)
      | null;
  };

  export interface Dock extends DockEventHandlers {}

  /** App-level dock / taskbar handle.
   *
   * A `"reopen"` event fires on macOS when the user clicks the dock icon;
   * the default behavior of showing the last hidden window is swallowed,
   * so listeners decide what (if anything) to do.
   */
  export class Dock extends EventTarget {
    constructor();

    /** Set a short text badge on the app's dock icon (macOS) or taskbar
     * icon (Windows). On Linux a badge of digits is the count on the app's
     * launcher where a dock reads `com.canonical.Unity.LauncherEntry`
     * (Ubuntu's dock, Dash to Dock, Plasma's task manager), else a `"(N) "`
     * prefix on the window titles (`Deno.desktop.platformFeatures().badge`
     * says which). Pass `null` or an empty string to clear the badge. */
    setBadge(text: string | null): void;

    /** Show a progress bar on the app's icon, as a browser shows a
     * download: drawn on the Dock tile (macOS, under the badge), the
     * taskbar button's progress (Windows), or the launcher's where a dock
     * reads `com.canonical.Unity.LauncherEntry` (Linux;
     * `Deno.desktop.platformFeatures().progress` says which). App-scoped:
     * it needs no window and stays while every window is closed.
     *
     * `value` runs from 0 to 1 (clamped); `null` removes the bar, and `NaN`
     * throws a `TypeError`. `mode` is `"normal"` (the default),
     * `"indeterminate"` (activity without a value; no bar on Linux),
     * `"error"` (red) or `"paused"` (yellow); the Linux launcher has no
     * colours. */
    setProgress(
      value: number | null,
      mode?: "normal" | "indeterminate" | "error" | "paused",
    ): void;

    /** Bounce the dock icon (macOS), flash the focused window's taskbar
     * button (Windows), or set the urgency hint on the focused window
     * (Linux).
     *
     * When `critical` is `false` (the default) this triggers a single
     * bounce; when `true` it bounces continuously until the app is
     * focused. */
    bounce(critical?: boolean): void;

    /** Set a custom right-click menu on the app's dock icon. Pass
     * `null` to remove any menu previously set.
     *
     * macOS: the Dock menu. Windows: the "Tasks" of the taskbar button's
     * jump list, where `Deno.desktop.menuCapabilities().jumpList` is true:
     * a jump list is flat (a submenu's items are listed in its place between
     * separators), and disabled items and roles are left out. Choosing a
     * task starts the app; with the single-instance lock on the running app
     * gets the click, else the app it started does, as soon as it listens.
     * The tasks stay after the app quits until a later `setMenu`. Click
     * events are delivered as `"menuclick"` events on
     * {@linkcode Deno.dock}. No-op on Linux. */
    setMenu(menu: MenuItem[] | null): void;

    /** The Dock menu as AppKit holds it now, read back from the OS (for
     * self-tests): `null` with no menu set, off macOS, and where
     * `Deno.desktop.menuCapabilities().snapshot` is `false`. */
    getMenu(): MenuSnapshotItem[] | null;

    /** Show or hide the app's dock icon.
     *
     * macOS only — controls the app's activation policy. No-op on
     * Windows and Linux. */
    setVisible(visible: boolean): void;

    /** The app's activation policy (macOS): `"regular"` (a Dock icon and a
     * menu bar), `"accessory"` (neither: a tray / menu-bar app) or
     * `"prohibited"`. Switching to regular also brings the app to the front.
     * Returns `false` where there is no policy (Windows, Linux). To start
     * without a Dock icon, set `desktop.app.activationPolicy: "accessory"` in
     * deno.json (written to the launch file), or `LSUIElement` in the
     * bundle. */
    setActivationPolicy(policy: ActivationPolicy): boolean;
    /** The current activation policy, or `null` where there is none. */
    getActivationPolicy(): ActivationPolicy | null;

    addEventListener<K extends keyof DockEventMap>(
      type: K,
      listener: (this: Dock, ev: DockEventMap[K]) => any,
      options?: boolean | AddEventListenerOptions,
    ): void;
    addEventListener(
      type: string,
      listener: EventListenerOrEventListenerObject,
      options?: boolean | AddEventListenerOptions,
    ): void;
    removeEventListener<K extends keyof DockEventMap>(
      type: K,
      listener: (this: Dock, ev: DockEventMap[K]) => any,
      options?: boolean | EventListenerOptions,
    ): void;
    removeEventListener(
      type: string,
      listener: EventListenerOrEventListenerObject,
      options?: boolean | EventListenerOptions,
    ): void;
  }

  /** App-level dock / taskbar singleton. */
  export const dock: Dock;

  /** The engine behind {@linkcode WebView}s: Chromium (CEF), WKWebView
   * (macOS), WebView2 (Windows) or WebKitGTK (Linux).
   *
   * @category Desktop
   * @experimental
   */
  export type WebViewEngine = "cef" | "wkwebview" | "webview2" | "webkitgtk";

  /** What {@linkcode Deno.desktop.webViewCapabilities} reports.
   *
   * @category Desktop
   * @experimental
   */
  export interface WebViewCapabilities {
    /** {@linkcode BrowserWindow.createWebView} works here (else it throws a
     * {@linkcode WebViewError} with code `"unsupported"`). */
    supported: boolean;
    /** The engine that draws the views; `null` when unsupported. */
    engine: WebViewEngine | null;
    /** {@linkcode WebView.capture} works. */
    capture: boolean;
    /** {@linkcode WebView.evaluate} works. */
    evaluate: boolean;
    /** A partition other than `"ephemeral"` / `"ephemeral:*"` is kept on
     * disk across launches (else every partition is in memory). */
    persistentPartitions: boolean;
    /** `permissions: "ask"` shows a prompt (else it refuses like
     * `"deny"`). */
    permissionPrompts: boolean;
    /** {@linkcode WebView.raise}, {@linkcode WebView.lower} and
     * {@linkcode WebView.setZOrder} reorder a window's views. */
    zOrder: boolean;
    /** {@linkcode WebView.setZoom} / {@linkcode WebView.getZoom}. */
    zoom: boolean;
    /** {@linkcode WebView.find} and the `"find-result"` event. */
    find: boolean;
    /** {@linkcode WebView.openDevTools}. */
    devTools: boolean;
    /** The `"context-menu"` event and `contextMenu: "app"`. */
    contextMenu: boolean;
    /** {@linkcode WebView.print}. */
    print: boolean;
    /** `clipboardRead` / `clipboardWrite` are honored. */
    clipboard: boolean;
    /** The app menu's accelerators (⌘W, ⌘T, …) reach the menu before the
     * view's page, as in a browser: the item fires and the page never sees
     * the key. */
    menuAccelerators: boolean;
    /** A keydown the page didn't handle is reported as a `"key"` event
     * (`forwarded: false`). */
    unhandledKeys: boolean;
    /** `forwardKeys` / {@linkcode WebView.setForwardKeys} work. */
    forwardKeys: boolean;
    /** {@linkcode WebView.blur} hands the keyboard back to the window's
     * page. */
    blur: boolean;
    /** A forwarded keydown's keyup comes as a `"key"` event with
     * `type: "keyup"`. */
    keyUp: boolean;
    /** A `forwardKeys` entry with a leading `!` (`"!CmdOrCtrl+W"`) is
     * matched before the app menu's accelerators. */
    forwardKeysBeforeMenu: boolean;
    /** `downloads: "app"` works: each download comes as `"download"`
     * events and {@linkcode WebView.controlDownload} decides it. */
    downloadEvents: boolean;
    /** {@linkcode WebView.controlDownload} takes `"pause"` and
     * `"resume"`. */
    downloadPause: boolean;
    /** `permissions: "app"` works: each request comes as a
     * `"permission-request"` event and
     * {@linkcode WebView.respondToPermissionRequest} answers it. */
    permissionRequests: boolean;
    /** WebAuthn (`navigator.credentials.create()` / `.get()`) in a view's
     * page for any relying party, not only the app's associated domains:
     * `"platform"` with the OS platform authenticator and passkey sheet
     * (Touch ID / iCloud Keychain, Windows Hello), `"security-key"` with
     * roaming security keys (USB / NFC) only, `false` when the engine
     * refuses or cannot show the ceremony for an arbitrary relying party.
     * WKWebView reports `"platform"` only when the app is signed with the
     * `com.apple.developer.web-browser.public-key-credential` entitlement;
     * WebView2 reports what Windows offers; WebKitGTK and CEF report
     * `false`. */
    webauthn: "platform" | "security-key" | false;
    /** {@linkcode Deno.desktop.setWebAuthnProvider} works: the app's
     * handler receives the WebAuthn ceremonies pages start, in views and in
     * windows' own pages (WebKitGTK, WKWebView on macOS 11+, WebView2;
     * never CEF). */
    webauthnProvider: boolean;
    /** `allowPopups: "window"` works: a popup opens in a new window with a
     * {@linkcode WebView} of its own (else {@linkcode BrowserWindow.createWebView}
     * throws a {@linkcode WebViewError} with code `"unsupported"`). */
    popupWindows: boolean;
    /** {@linkcode Deno.desktop.clearBrowsingData} works. */
    clearData: boolean;
    /** {@linkcode Deno.desktop.contentRules} works; which rule actions this
     * engine enforces: `contentRules.actions()`. */
    contentBlocking: boolean;
    /** `contentRules.blockedCount()` counts the requests a view's rule
     * lists blocked (WebView2, CEF; WKWebView and WebKitGTK block inside
     * WebKit and report nothing). */
    contentBlockedCount: boolean;
    /** Native `file://` loading with explicit read-access scope. */
    fileUrl?: boolean;
    /** Live TLS / certificate inspection (`securityInfo()`, `"security-changed"`). */
    tlsInfo?: boolean;
    /** Interceptable `"certificate-error"` events and `respondToCertificateError()`. */
    certError?: boolean;
    /** Per-view process termination events and `terminate()`. */
    processLifecycle?: boolean;
    /** Hang / recovery reporting (`"responsive"`). */
    processResponsive?: boolean;
    /** Per-view renderer process info (`processInfo()`). */
    processInfo?: boolean;
    /** Per-partition third-party cookie blocking. */
    thirdPartyCookies?: boolean;
    /** Per-partition `navigator.globalPrivacyControl = true` JS signal. */
    gpcJs?: boolean;
    /** Per-partition `Sec-GPC: 1` HTTP request header injection. */
    gpcHeader?: boolean;
    /** Runtime per-view inspectability toggle (`setInspectable()` / `isInspectable()`). */
    inspectable?: boolean;
    /** Save page as PDF (`printToPdf()`). */
    printToPdf?: boolean;
    /** Picture-in-Picture (`togglePictureInPicture()`). */
    pictureInPicture: boolean;
    /** Per-view audio mute and playback state (`setMuted()`, `isMuted()`, `"media-state"`). */
    mediaControls: boolean;
    /** OS Now Playing & hardware media keys integration. */
    mediaSession: boolean;
    /** Local token-gated Chrome DevTools Protocol server (`enableCdp()`, `disableCdp()`). */
    cdp: boolean;
    /** Native engine CDP passthrough (WebView2 / CEF) vs WebKit CDP bridge. */
    cdpNative: boolean;
    /** Per-partition browser extensions (`loadWebViewExtension()`, etc.). */
    extensions: boolean;
    /** Native tab suspension (`setSuspended()` / `isSuspended()`). */
    suspend: boolean;
    /** Full-page screenshot capture beyond viewport (`capture({ fullPage: true })`). */
    captureFullPage: boolean;
    /** Clipped screenshot capture (`capture({ clip })`). */
    captureClip: boolean;
    /** Per-partition cookie inspection and deletion (`listWebViewCookies()`, `deleteWebViewCookie()`). */
    cookies: boolean;
    /** Strict per-tab process isolation (`isolatedProcess: true`). */
    isolatedProcess: boolean;
    /** Per-view autoplay policy (`autoplayPolicy: "allow" | "user-gesture" | "no-audio"`). */
    autoplayPolicy: boolean;
    /** Per-view initial background color (`backgroundColor: "#rgb" | "#rrggbb" | "#rrggbbaa" | "transparent"`). */
    backgroundColor: boolean;
    /** Per-view media playback pause and suspension (`pauseAllMediaPlayback()`, `setMediaPlaybackSuspended()`). */
    mediaPlaybackSuspension: boolean;
    /** Programmatic URL download (`BrowserWindow.downloadURL()`, `WebView.downloadURL()`). */
    downloadURL: boolean;
  }

  /** A permission a page in a {@linkcode WebView} asked for
   * (`permissions: "app"`).
   *
   * @category Desktop
   * @experimental
   */
  export type WebViewPermission =
    | "camera"
    | "microphone"
    | "screen"
    | "geolocation"
    | "notifications"
    | "midi"
    | "pointer-lock"
    | "storage-access"
    | "sensors"
    | "clipboard-read"
    | "window-management"
    | "local-fonts"
    | "file-system"
    | "multiple-downloads"
    | "autoplay";

  /** A `"download"` event of a {@linkcode WebView} created with
   * `downloads: "app"`. Every event of one download carries the same `id`,
   * `url` and `filename`.
   *
   * @category Desktop
   * @experimental
   */
  export interface WebViewDownload {
    /** Names the download in {@linkcode WebView.controlDownload}. */
    id: number;
    /** `"requested"` first: nothing is written until the app answers with
     * `"save"`, `"saveAs"` or `"cancel"`. Then `"progressing"` (at most 5
     * a second, and once on each pause / resume). `"completed"` and
     * `"cancelled"` are the last event of a download; so is
     * `"interrupted"` unless `canResume` is `true`, when `"resume"` or
     * `"cancel"` ends the wait. Closing the view cancels its downloads. */
    state:
      | "requested"
      | "progressing"
      | "completed"
      | "cancelled"
      | "interrupted";
    url: string;
    /** The suggested name, reduced to a bare file name (never a path). */
    filename: string;
    mimeType?: string;
    /** Left out while unknown. */
    totalBytes?: number;
    receivedBytes: number;
    /** Where it is being saved, once decided. */
    path?: string;
    paused?: true;
    canResume?: boolean;
    /** Why it was interrupted. */
    reason?: "network" | "server" | "file" | "crash" | "failed";
  }

  /** A `"permission-request"` event of a {@linkcode WebView} created with
   * `permissions: "app"`.
   *
   * @category Desktop
   * @experimental
   */
  export type WebViewPermissionRequest =
    | {
      /** Names the request in
       * {@linkcode WebView.respondToPermissionRequest}. */
      id: number;
      state: "requested";
      /** The origin that asked (`"https://example.com"`). */
      origin: string;
      /** What it asked for; one request may name several. */
      permissions: WebViewPermission[];
      /** The frame that asked, where the engine says (CEF for camera,
       * microphone and screen; WKWebView; WebView2). */
      frame?: { isMain: boolean; origin?: string };
    }
    | {
      id: number;
      /** The request went away unanswered (the page navigated, the engine
       * withdrew it, or the view closed) and was refused. */
      state: "cancelled";
    };

  /** One item of a menu read back from the OS
   * ({@linkcode BrowserWindow.getApplicationMenu},
   * {@linkcode Dock.getMenu}).
   *
   * @category Desktop
   * @experimental
   */
  export interface MenuSnapshotItem {
    type: "item" | "submenu" | "separator";
    /** The title the native item shows. */
    label: string;
    /** A custom item's id. */
    id?: string;
    /** The role an item was built from. */
    role?: string;
    enabled: boolean;
    checked: boolean;
    visible: boolean;
    /** The key the native item is bound to, in canonical form:
     * `"Ctrl+Alt+Shift+Super+<Key>"` with the modifiers present (Command
     * is `Super`). */
    accelerator?: string;
    submenu?: MenuSnapshotItem[];
  }

  /** Where a {@linkcode WebView} sits: CSS pixels relative to the top-left
   * of its window's page viewport.
   *
   * @category Desktop
   * @experimental
   */
  export interface WebViewBounds {
    x: number;
    y: number;
    width: number;
    height: number;
  }

  /** Options of {@linkcode BrowserWindow.createWebView}.
   *
   * @category Desktop
   * @experimental
   */
  export interface WebViewOptions {
    /** The page to load: an `http:` or `https:` URL (anything else throws
     * code `"not_allowed_url"`). */
    url: string;
    /** Where the view sits in the window. */
    bounds: WebViewBounds;
    /** The storage (cookies, local storage, cache) the view uses, never
     * the app's own: 1 to 64 characters of `[A-Za-z0-9._:-]`, the first
     * alphanumeric. Views with the same partition share it. `"ephemeral"`
     * or `"ephemeral:<name>"` is kept in memory and gone when the app
     * exits; any other name is kept on disk where
     * {@linkcode WebViewCapabilities.persistentPartitions} says so.
     * @default {"webview:default"} */
    partition?: string;
    /** @default {true} */
    visible?: boolean;
    /** What `window.open` and `target="_blank"` links do: `"same-view"`
     * loads the URL in this view, `"browser"` opens an http(s) URL in the
     * system browser, `"deny"` opens nothing and fires `"new-window"`,
     * `"window"` opens a popup the page opened on a user gesture in a new
     * window with a view of its own (where
     * `webViewCapabilities().popupWindows`; `unsupported` elsewhere): the
     * `"new-window"` event (`disposition: "popup-window"`) hands it over as
     * `detail.webView`. A popup has this view's options (its partition, so
     * the same cookies and storage) and, where the engine keeps it, the
     * page's `window.opener`; the page's `window.close()` closes it. A
     * popup without a user gesture, or past 16 open at once, is not opened
     * (`"new-window"` with `"popup"` / `"tab"`, as under `"deny"`). Other
     * schemes never open. A link opened with Cmd / Ctrl or the middle
     * button is never a popup (see {@linkcode WebViewNewWindow}).
     * @default {"same-view"} */
    allowPopups?: "deny" | "same-view" | "browser" | "window";
    /** `"deny"` cancels downloads, `"ask"` shows the save panel,
     * `"browser"` hands the URL to the system browser, `"app"` reports each
     * download as `"download"` events for the app to decide with
     * {@linkcode WebView.controlDownload} (where
     * `webViewCapabilities().downloadEvents`; refused as `invalid`
     * elsewhere). @default {"deny"} */
    downloads?: "deny" | "ask" | "browser" | "app";
    /** Camera, microphone, geolocation, notifications and the like:
     * `"deny"` refuses without a prompt, `"ask"` prompts naming the origin,
     * `"app"` reports each request as a `"permission-request"` event for
     * the app to answer with
     * {@linkcode WebView.respondToPermissionRequest} (where
     * `webViewCapabilities().permissionRequests`; refused as `invalid`
     * elsewhere). @default {"deny"} */
    permissions?: "deny" | "ask" | "app";
    /** Replaces the engine's user agent string for this view. */
    userAgent?: string;
    /** `"native"`: the engine's own context menu; `"app"`: none, so the
     * app draws its own from the `"context-menu"` event (which fires in
     * both modes). @default {"native"} */
    contextMenu?: "native" | "app";
    /** The page may read the clipboard. @default {false} */
    clipboardRead?: boolean;
    /** The page may write the clipboard (on a user gesture).
     * @default {true} */
    clipboardWrite?: boolean;
    /** Accelerators (`"CmdOrCtrl+1"`, `"Meta+Shift+L"`: the syntax global
     * shortcuts and menus take) whose keys go to the app as `"key"` events
     * (`forwarded: true`) instead of the page; at most 64, each 1 to 64
     * characters (a leading `!` counted). The app menu's accelerators win
     * over an entry, unless it starts with `!` (`"!CmdOrCtrl+W"`), which is
     * matched before them (`webViewCapabilities().forwardKeysBeforeMenu`).
     * Where `webViewCapabilities().keyUp`, a forwarded keydown's keyup comes
     * as a `"key"` event with `type: "keyup"`. */
    forwardKeys?: string[];
    /** Strict per-tab process isolation: unrelated tabs never coalesce onto a
     * shared web content process (only `window.opener` popups share). */
    isolatedProcess?: boolean;
    /** Per-view media autoplay policy (`"allow"` default, `"user-gesture"`, or
     * `"no-audio"`). Where `webViewCapabilities().autoplayPolicy`. */
    autoplayPolicy?: "allow" | "user-gesture" | "no-audio";
    /** Per-view initial background color (`"transparent"`, `"#rgb"`, `"#rrggbb"`,
     * or `"#rrggbbaa"`). Where `webViewCapabilities().backgroundColor`. */
    backgroundColor?: string;
  }

  /** A {@linkcode WebView}'s main-frame load state.
   *
   * @category Desktop
   * @experimental
   */
  export type WebViewLoadState =
    | "loading"
    | "interactive"
    | "complete"
    | "failed";

  /** What {@linkcode WebView.state} returns.
   *
   * @category Desktop
   * @experimental
   */
  export interface WebViewState {
    url: string;
    title: string;
    /** The last load state (`"complete"` before the first navigation). */
    load: WebViewLoadState;
    canGoBack: boolean;
    canGoForward: boolean;
    visible: boolean;
    bounds: WebViewBounds;
    /** Its place among the window's views: higher is above, equal ones
     * keep their creation order. */
    zOrder: number;
  }

  /** The `code` of a {@linkcode WebViewError}.
   *
   * @category Desktop
   * @experimental
   */
  export type WebViewErrorCode =
    | "unsupported"
    | "not_allowed_url"
    | "limit"
    | "closed"
    | "invalid"
    | "failed"
    | "error"
    | "not_serializable"
    | "not_allowed";

  /** How the {@linkcode WebView} methods and
   * {@linkcode BrowserWindow.createWebView} throw or reject.
   *
   * @category Desktop
   * @experimental
   */
  export interface WebViewError extends Error {
    name: "WebViewError";
    /**
     * - `unsupported`: no web view engine here (see
     *   {@linkcode Deno.desktop.webViewCapabilities}), or the operation
     *   isn't (`capture`, `evaluate`).
     * - `not_allowed_url`: not an `http:` / `https:` URL.
     * - `limit`: the window holds as many views as it can (32).
     * - `closed`: the view, or its window, is closed.
     * - `invalid`: a bad argument (the message says which).
     * - `failed`: the engine failed.
     * - `error`: the evaluated script threw or rejected (the message is
     *   its error's).
     * - `not_serializable`: the evaluated script's value can't be JSON (a
     *   function, a cycle, a DOM node).
     * - `not_allowed`: {@linkcode WebView.openDevTools} where the app's
     *   DevTools are off (a packaged app without `inspectable: true`).
     */
    code: WebViewErrorCode;
  }

  /** The `detail` of a {@linkcode WebView}'s `"new-window"` event:
   *
   * - `"popup"` / `"tab"`: a popup the view didn't open (`allowPopups:
   *   "deny"`, or one `"window"` could not open); `"popup"` when the page
   *   gave window features.
   * - `"background-tab"` / `"foreground-tab"`: the user opened a link with
   *   Cmd (macOS) / Ctrl (Windows, Linux) held, or with the middle button;
   *   `"foreground-tab"` with Shift held too. Nothing loads, whatever
   *   `allowPopups` says: the app opens `url` where it likes. Only for a URL
   *   the view could load.
   * - `"popup-window"` (`allowPopups: "window"`): the popup opened in the
   *   new window `windowId` in its own view, `webView` (id `webviewId`),
   *   before any event of it. Its events go to `webView`, whose
   *   `"closed"` ends only it; after this view's own `"closed"`, nothing
   *   more is reported of its popups (they stay open until closed).
   *
   * @category Desktop
   * @experimental
   */
  export type WebViewNewWindow =
    | {
      url: string;
      disposition: "popup" | "tab" | "background-tab" | "foreground-tab";
    }
    | {
      url: string;
      disposition: "popup-window";
      /** The new window's id (it has no {@linkcode BrowserWindow}). */
      windowId: number;
      /** The popup view's id ({@linkcode WebView.id}). */
      webviewId: number;
      /** The popup view: `window` is `null`, `opener` the view that
       * opened it. */
      webView: WebView;
    };

  /** The `detail` of each {@linkcode WebView} event.
   *
   * @category Desktop
   * @experimental
   */
  export interface WebViewEventDetailMap {
    title: { title: string };
    /** Each committed main-frame URL change, same-document ones included. */
    url: { url: string; canGoBack: boolean; canGoForward: boolean };
    /** `"loading"` when a main-frame navigation starts, `"interactive"`
     * when its document commits, `"complete"` when it finishes, `"failed"`
     * (with `error`) when it fails; a stopped or replaced navigation ends
     * with no `"failed"`. */
    load: {
      state: WebViewLoadState;
      url: string;
      error?: {
        code: "network" | "dns" | "tls" | "blocked" | "aborted" | "failed";
        message: string;
      };
    };
    console: {
      level: "log" | "info" | "warn" | "error" | "debug";
      message: string;
      source?: string;
      line?: number;
    };
    /** The native view gained or lost keyboard focus. `reason` says why it
     * lost it when the app did it: `"hidden"` (the view was hidden while it
     * had the focus, which goes back to the window's page) or `"blur"`
     * ({@linkcode WebView.blur}); absent otherwise. */
    "focus-change": { focused: boolean; reason?: "hidden" | "blur" };
    /** A popup or a link the view didn't open in place (see
     * {@linkcode WebViewNewWindow}). */
    "new-window": WebViewNewWindow;
    /** Exactly once, last: after {@linkcode WebView.close} or when the
     * window closes (a popup's: its window closes, or its page called
     * `window.close()`). */
    closed: Record<string, never>;
    /** After {@linkcode WebView.find}: the match count and the highlighted
     * one (1-based; 0 when none). */
    "find-result": { matches: number; activeMatch: number };
    /** A context-menu request in the view, in both `contextMenu` modes;
     * `x` / `y` in CSS pixels from the view's top-left. */
    "context-menu": {
      x: number;
      y: number;
      linkUrl?: string;
      imageUrl?: string;
      selectionText?: string;
      isEditable: boolean;
      mediaType?: "image" | "video" | "audio" | "canvas" | "plugin";
    };
    /** A key the app gets from the view (DOM `KeyboardEvent` names and
     * values): `forwarded: true` for one of `forwardKeys` (the page never
     * had it), `false` for a keydown the page didn't handle, reported after
     * it (where `unhandledKeys`). */
    key: {
      /** `"keyup"` for the keyup of a forwarded keydown (where
       * `webViewCapabilities().keyUp`), matched by `code`; a key still down
       * when the view loses the focus gets its keyup then. */
      type: "keydown" | "keyup";
      key: string;
      code: string;
      altKey: boolean;
      ctrlKey: boolean;
      metaKey: boolean;
      shiftKey: boolean;
      repeat: boolean;
      forwarded: boolean;
    };
    /** A download of a view created with `downloads: "app"`. */
    download: WebViewDownload;
    /** A permission request of a view created with `permissions: "app"`. */
    "permission-request": WebViewPermissionRequest;
    /** Media playback / mute / Picture-in-Picture / MediaSession state change. */
    "media-state": WebViewMediaState;
    /** Native Chrome DevTools Protocol event from a subscribed domain. */
    "cdp-event": { method: string; params: Record<string, unknown> };
    /** Browser extension action update or permission prompt in this view's partition. */
    "extension-event": WebViewExtensionEvent;
    /** OS hardware media key or Now Playing remote command for this view. */
    "media-command": WebViewMediaCommand;
  }

  /** Clip rectangle in CSS pixels for {@linkcode WebView.capture}.
   *
   * @category Desktop
   * @experimental
   */
  export interface WebViewCaptureClip {
    x: number;
    y: number;
    width: number;
    height: number;
  }

  /** Renderer process metrics returned by {@linkcode WebView.processInfo}.
   *
   * @category Desktop
   * @experimental
   */
  export interface WebViewProcessInfo {
    pid?: number;
    memoryBytes?: number;
    cpuPercent?: number;
  }

  /** A cookie entry returned by {@linkcode Deno.desktop.listWebViewCookies}.
   *
   * @category Desktop
   * @experimental
   */
  export interface WebViewCookie {
    name: string;
    value: string;
    domain: string;
    path: string;
    expires?: number;
    httpOnly: boolean;
    secure: boolean;
    sameSite?: "none" | "lax" | "strict";
    session: boolean;
  }

  /** Cookie selector passed to {@linkcode Deno.desktop.deleteWebViewCookie}.
   *
   * @category Desktop
   * @experimental
   */
  export interface WebViewCookieDescriptor {
    name: string;
    domain: string;
    path?: string;
  }

  /** System Now Playing metadata passed to {@linkcode WebView.setNowPlaying}.
   *
   * @category Desktop
   * @experimental
   */
  export interface WebViewNowPlaying {
    title?: string;
    artist?: string;
    album?: string;
    artwork?: string;
    playing?: boolean;
    durationSec?: number;
    positionSec?: number;
    canNext?: boolean;
    canPrevious?: boolean;
    active?: boolean;
  }

  /** OS hardware media key / Now Playing remote command event payload.
   *
   * @category Desktop
   * @experimental
   */
  export interface WebViewMediaCommand {
    command:
      | "play"
      | "pause"
      | "toggle"
      | "next"
      | "previous"
      | "stop"
      | "seek";
    positionSec?: number;
  }

  /** Media playback state of a {@linkcode WebView}.
   *
   * @category Desktop
   * @experimental
   */
  export interface WebViewMediaState {
    playing: boolean;
    audible: boolean;
    muted: boolean;
    pip: boolean;
    title?: string;
    artist?: string;
    artwork?: string;
  }

  /** Active local CDP session returned by {@linkcode WebView.enableCdp}.
   *
   * @category Desktop
   * @experimental
   */
  export interface WebViewCdpSession {
    wsUrl: string;
    httpUrl: string;
    inspectorUrl: string;
    token: string;
    native: boolean;
    unsupportedDomains: string[];
  }

  /** Loaded browser extension metadata for a {@linkcode WebView} partition.
   *
   * @category Desktop
   * @experimental
   */
  export interface WebViewExtensionInfo {
    id: string;
    name: string;
    version: string;
    enabled: boolean;
    partition: string;
    path?: string;
    hasPopup: boolean;
  }

  /** Extension action or permission prompt event emitted on a {@linkcode WebView}.
   *
   * @category Desktop
   * @experimental
   */
  export type WebViewExtensionEvent =
    | {
      kind: "action-updated";
      partition: string;
      extensionId: string;
      enabled: boolean;
      badgeText?: string;
      title?: string;
    }
    | {
      kind: "permission-request";
      requestId: number;
      partition: string;
      extensionId: string;
      permissions: string[];
      origins: string[];
    };

  /** The events of a {@linkcode WebView}.
   *
   * @category Desktop
   * @experimental
   */
  export type WebViewEventMap = {
    [K in keyof WebViewEventDetailMap]: CustomEvent<WebViewEventDetailMap[K]>;
  };

  /** A web page shown in a native child view of a window, above the
   * window's own page (it draws over all of the page's HTML). Made with
   * {@linkcode BrowserWindow.createWebView}; not constructible.
   *
   * The view is isolated from the app: it never gets the desktop bridge
   * (no bindings), the app's storage or the window's navigation guard, and
   * it navigates only to `http:` / `https:` pages. It closes with its
   * window; a reload or navigation of the window's page leaves it open.
   *
   * ```ts
   * const view = win.createWebView({
   *   url: "https://example.com/",
   *   bounds: { x: 0, y: 40, width: 800, height: 560 },
   * });
   * view.addEventListener("title", (e) => win.setTitle(e.detail.title));
   * const title = await view.evaluate("document.title");
   * ```
   *
   * @category Desktop
   * @experimental
   */
  export class WebView extends EventTarget {
    private constructor();
    /** The runtime's id for the view. */
    readonly id: number;
    /** The window it is in; `null` for a popup (`allowPopups: "window"`),
     * whose window has no {@linkcode BrowserWindow}. */
    readonly window: BrowserWindow<any> | null;
    /** The id of the window it is in. */
    readonly windowId: number;
    /** The view whose page opened it (`allowPopups: "window"`); `null`
     * for a view made with {@linkcode BrowserWindow.createWebView}. */
    readonly opener: WebView | null;
    /** True once {@linkcode WebView.close} was called or `"closed"` fired. */
    readonly closed: boolean;
    /** Move / resize the view. No-op once closed. */
    setBounds(bounds: WebViewBounds): void;
    /** Show or hide the view. No-op once closed. */
    setVisible(visible: boolean): void;
    /** Load `url` (an `http:` or `https:` URL). Throws a
     * {@linkcode WebViewError}: `not_allowed_url`, `closed`. */
    navigate(url: string): void;
    /** Go back in the view's history. No-op once closed. */
    back(): void;
    /** Go forward in the view's history. No-op once closed. */
    forward(): void;
    /** Reload the page (`ignoreCache`: bypass the cache). No-op once
     * closed. */
    reload(options?: { ignoreCache?: boolean }): void;
    /** Stop loading. No-op once closed. */
    stop(): void;
    /** Move keyboard focus into the view (`"focus-change"` reports when it
     * leaves). No-op once closed. */
    focus(): void;
    /** Hand the keyboard focus back to the window's page if the view has
     * it, without activating the app or reordering windows
     * (`"focus-change"` with `reason: "blur"`). `true` also when the view
     * didn't have the focus; `false` where unsupported
     * (`webViewCapabilities().blur`) or once closed. */
    blur(): boolean;
    /** The view's URL, title, load state, history and place. Throws a
     * {@linkcode WebViewError} with code `closed` once closed. */
    state(): WebViewState;
    /** What the view shows now: PNG bytes, or JPEG at `quality` (0 to 100,
     * default 90), at `scale` output pixels per CSS pixel (above 0, at
     * most 4; default the device pixels). `{ format: "jpeg", scale: 1 }` is
     * the cheap snapshot to show in place of the view while HTML covers
     * it. Rejects with a {@linkcode WebViewError} (`closed`,
     * `unsupported`, `failed`, `invalid`). */
    capture(
      options?: {
        format?: "png" | "jpeg";
        quality?: number;
        scale?: number;
        fullPage?: boolean;
        clip?: WebViewCaptureClip;
      },
    ): Promise<Uint8Array>;
    /** Run `script` as a classic script in an isolated world of the page
     * (it shares the DOM, not the page's globals) and resolve with its
     * completion value, awaited if it is a promise, through JSON
     * (`undefined` is `null`). Rejects with a {@linkcode WebViewError}:
     * `error` (it threw or rejected), `not_serializable`, `closed`,
     * `unsupported`. */
    evaluate(script: string): Promise<unknown>;
    /** Put the view above the window's other views. `false` where
     * unsupported (`webViewCapabilities().zOrder`) or once closed. */
    raise(): boolean;
    /** Put the view below the window's other views. `false` where
     * unsupported or once closed. */
    lower(): boolean;
    /** Set its place among the window's views (a 32-bit integer; higher is
     * above, equal ones keep their creation order; a new view starts on
     * top). `false` where unsupported or once closed. */
    setZOrder(zOrder: number): boolean;
    /** Page zoom (1 is 100%, 0.25 to 5). `false` where unsupported or once
     * closed. */
    setZoom(factor: number): boolean;
    /** The page zoom. Throws a {@linkcode WebViewError}: `closed`,
     * `unsupported`. */
    getZoom(): number;
    /** Highlight the next match of `text` (the previous one with
     * `forward: false`; repeating the same text moves on); a
     * `"find-result"` event reports the count. `false` where unsupported
     * or once closed. */
    find(
      text: string,
      options?: { forward?: boolean; matchCase?: boolean },
    ): boolean;
    /** Clear the find highlight. `false` where unsupported or once
     * closed. */
    stopFind(): boolean;
    /** Open DevTools for the view. With `mode: "native"` (default), opens the
     * engine's native inspector. With `mode: "cdp"`, starts the local token-gated
     * CDP server and opens the bundled DevTools frontend in a window. Throws a
     * {@linkcode WebViewError}: `not_allowed`, `unsupported`, `closed`. */
    openDevTools(
      options?: { mode?: "native" | "cdp" },
    ): void | Promise<BrowserWindow<any>>;
    /** Mute or unmute audio playback in this view. */
    setMuted(muted: boolean): void;
    /** Whether audio playback is currently muted in this view. */
    isMuted(): boolean;
    /** Toggle Picture-in-Picture mode for the active video in this view. */
    togglePictureInPicture(): Promise<boolean>;
    /** Query the current media playback, mute, PiP, and MediaSession state. */
    mediaState(): Promise<WebViewMediaState>;
    /** Start a local loopback token-gated CDP server for this view. Refused on
     * private / ephemeral partitions. */
    enableCdp(): Promise<WebViewCdpSession>;
    /** Stop the local CDP server for this view, if running. */
    disableCdp(): boolean;
    /** Query renderer process metrics (PID, RAM bytes, CPU %) for this view. */
    processInfo(): Promise<WebViewProcessInfo>;
    /** Suspend (`true`) or resume (`false`) this view to reclaim RAM while
     * preserving scroll position and form state. */
    setSuspended(suspended: boolean): Promise<boolean>;
    /** Whether this view is currently suspended. */
    isSuspended(): boolean;
    /** Update (or pass `null` to clear) OS Now Playing metadata and playback
     * state for this view. */
    setNowPlaying(metadata: WebViewNowPlaying | null): void;
    /** Pause all active media playback in this view without suspending future
     * playback. Where `webViewCapabilities().mediaPlaybackSuspension`. */
    pauseAllMediaPlayback(): void;
    /** Suspend (`true`) or resume (`false`) all media playback in this view.
     * Where `webViewCapabilities().mediaPlaybackSuspension`. */
    setMediaPlaybackSuspended(suspended: boolean): void;
    /** Initiate a programmatic download of an `http:` / `https:` URL through
     * this view's download pipeline. Where `webViewCapabilities().downloadURL`.
     * Throws a {@linkcode WebViewError} on refusal (`closed`, `invalid`,
     * `not_allowed_url`, `unsupported`). */
    downloadURL(url: string, options?: Record<string, unknown>): void;
    /** Replace the accelerators the view hands to the app as `"key"`
     * events (see {@linkcode WebViewOptions.forwardKeys}). `false` where
     * unsupported (`webViewCapabilities().forwardKeys`) or once closed. */
    setForwardKeys(keys: string[]): boolean;
    /** Decide or control a download of a view created with
     * `downloads: "app"` (`id` from its `"download"` events):
     *
     * - `"save"`: answer a requested download by writing it to `path`
     *   (absolute; its directory must exist; a file there is replaced).
     *   Requires write permission for `path`.
     * - `"saveAs"`: answer it with the OS save panel (dismissing the panel
     *   cancels the download).
     * - `"cancel"`: at any time before its last event.
     * - `"pause"` / `"resume"`: where
     *   `webViewCapabilities().downloadPause`; `"resume"` also restarts an
     *   interrupted download whose `canResume` is `true`.
     *
     * Throws a {@linkcode WebViewError}: `invalid` (no such download, a
     * finished one, an action its state does not take, or a bad path),
     * `unsupported`, `closed`, `failed`. */
    controlDownload(
      id: number,
      action: "save",
      path: string,
    ): void;
    controlDownload(
      id: number,
      action: "saveAs" | "cancel" | "pause" | "resume",
    ): void;
    /** Allow or refuse a permission request of a view created with
     * `permissions: "app"` (`id` from its `"permission-request"` event). An
     * allowed capture still needs the OS's own consent for the app. Throws
     * a {@linkcode WebViewError}: `invalid` (no such request: answered or
     * cancelled), `unsupported`, `closed`. */
    respondToPermissionRequest(id: number, allow: boolean): void;
    /** Open the OS print dialog for the page. `false` where unsupported or
     * once closed. */
    print(): boolean;
    /** Close the view: `"closed"` fires once. Idempotent. */
    close(): void;

    addEventListener<K extends keyof WebViewEventMap>(
      type: K,
      listener: (this: WebView, ev: WebViewEventMap[K]) => any,
      options?: boolean | AddEventListenerOptions,
    ): void;
    addEventListener(
      type: string,
      listener: EventListenerOrEventListenerObject,
      options?: boolean | AddEventListenerOptions,
    ): void;
    removeEventListener<K extends keyof WebViewEventMap>(
      type: K,
      listener: (this: WebView, ev: WebViewEventMap[K]) => any,
      options?: boolean | EventListenerOptions,
    ): void;
    removeEventListener(
      type: string,
      listener: EventListenerOrEventListenerObject,
      options?: boolean | EventListenerOptions,
    ): void;
  }

  /** The tray icon's bounding rectangle in screen coordinates, in the same
   * top-left-origin space as {@linkcode BrowserWindow.setPosition}. Use it to
   * anchor a popover window under the icon. */
  export interface TrayBounds {
    x: number;
    y: number;
    width: number;
    height: number;
  }

  export interface TrayPanelOptions {
    /** URL to load in the panel window. */
    url?: string;
    /** Panel width in pixels. @default {360} */
    width?: number;
    /** Panel height in pixels. @default {480} */
    height?: number;
    /** Hide the panel when it loses focus (click-outside to dismiss).
     * @default {true} */
    hideOnBlur?: boolean;
    /** Override where the panel is placed. Receives the tray icon's bounds
     * and the panel size, and returns the top-left screen position. The
     * default centers the panel horizontally under the icon — correct for a
     * top menu bar; provide this to place it elsewhere (e.g. above a
     * bottom-edge taskbar). */
    position?: (
      trayBounds: TrayBounds,
      panelSize: { width: number; height: number },
    ) => { x: number; y: number };
  }

  /** Handle to a tray-attached popover window created by
   * {@linkcode Tray.attachPanel}. */
  export interface TrayPanel {
    /** The underlying panel window — use it to `bind()`, `executeJs()`,
     * open devtools, etc. */
    readonly window: BrowserWindow;
    /** Whether the panel is currently shown. */
    readonly visible: boolean;
    /** Show the panel, positioned under the tray icon. */
    show(): void;
    /** Hide the panel. */
    hide(): void;
    /** Toggle the panel's visibility. */
    toggle(): void;
    /** Detach the panel: remove the tray/blur listeners and close the
     * window. */
    destroy(): void;
  }

  /** Electron's window level names (see
   * {@linkcode BrowserWindow.setAlwaysOnTop}). */
  export type WindowLevel =
    | "normal"
    | "floating"
    | "torn-off-menu"
    | "modal-panel"
    | "main-menu"
    | "status"
    | "pop-up-menu"
    | "screen-saver";

  /** See {@linkcode Dock.setActivationPolicy}. */
  export type ActivationPolicy = "regular" | "accessory" | "prohibited";

  /** A tray icon's mouse event. Every button's click is a `"click"` (its
   * `button` says which); a right click is also `"contextmenu"`, a middle
   * click `"auxclick"`, a double click (`double: true`) also `"dblclick"`. */
  export interface TrayMouseEvent extends Event {
    readonly button: "left" | "right" | "middle";
    readonly modifiers: {
      readonly shift: boolean;
      readonly ctrl: boolean;
      readonly alt: boolean;
      readonly meta: boolean;
    };
    /** The cursor in screen coordinates, `null` where the OS doesn't say
     * (some Linux tray hosts). */
    readonly x: number | null;
    readonly y: number | null;
    readonly double: boolean;
    readonly altKey: boolean;
    readonly ctrlKey: boolean;
    readonly shiftKey: boolean;
    readonly metaKey: boolean;
    readonly screenX: number;
    readonly screenY: number;
  }

  /** What {@linkcode Tray.capabilities} reports. */
  export interface TrayCapabilities {
    click: boolean;
    doubleClick: boolean;
    rightClick: boolean;
    middleClick: boolean;
    /** `"mouseenter"` / `"mouseleave"` (macOS, Windows). */
    hover: boolean;
    modifiers: boolean;
    position: boolean;
    /** {@linkcode Tray.popUpMenu}. */
    popUpMenu: boolean;
  }

  interface TrayEventMap {
    click: TrayMouseEvent;
    dblclick: TrayMouseEvent;
    contextmenu: TrayMouseEvent;
    auxclick: TrayMouseEvent;
    mouseenter: TrayMouseEvent;
    mouseleave: TrayMouseEvent;
    menuclick: CustomEvent<MenuClickDetail>;
  }

  type TrayEventHandlers = {
    [K in keyof TrayEventMap as `on${K}`]:
      | ((this: Tray, ev: TrayEventMap[K]) => any)
      | null;
  };

  export interface Tray extends TrayEventHandlers {}

  /** A persistent icon in the OS status area (macOS menu bar extras,
   * Windows system tray, Linux AppIndicator).
   *
   * The icon is removed from the OS when {@linkcode Tray.destroy} is
   * called. Multiple trays may be created.
   */
  export class Tray extends EventTarget implements Disposable {
    /** Creates the icon.
     *
     * @throws {Deno.errors.NotSupported} when no icon can be shown here,
     * with the reason in the message: on Linux, a session with no tray host
     * (no StatusNotifierWatcher and no XEmbed tray, as on stock GNOME
     * without the AppIndicator extension) or no appindicator library.
     * {@linkcode Deno.desktop.platformFeatures} reports the same
     * (`trayHost`, `trayReason`), so an app can check first and show a
     * window instead. When a tray host appears later (an extension
     * enabled, the shell restarted), `Deno.desktop` fires
     * `"platformfeatureschanged"`: create the tray again once `trayHost` is
     * true. The reason quotes `XDG_CURRENT_DESKTOP` only with env access to
     * it (`--allow-env`). */
    constructor();

    readonly trayId: number;

    /** Set the tray icon image from PNG-encoded bytes. */
    setIcon(pngBytes: Uint8Array): void;

    /** Set the tray icon used in OS dark mode. Pass `null` to clear
     * it. */
    setIconDark(pngBytes: Uint8Array | null): void;

    /** Set the tooltip shown on hover. Pass `null` or an empty string
     * to clear the tooltip. */
    setTooltip(text: string | null): void;

    /** Set the right-click context menu. Click events are delivered as
     * `"menuclick"` events on the tray. Pass `null` to remove any
     * menu previously set. */
    setMenu(menu: MenuItem[] | null): void;

    /** The tray icon's bounding rectangle in screen coordinates, or `null`
     * if the icon has no on-screen position yet or the platform can't report
     * it. Typically called from a `"click"` handler to position a popover
     * {@linkcode BrowserWindow} (created with `frameless` + `noActivate`)
     * under the icon. */
    getBounds(): TrayBounds | null;

    /** Open the tray's menu at the icon now (Electron's
     * `popUpContextMenu`). Returns `false` without a menu or where the OS
     * can't (Linux: the tray host opens the menu itself). */
    popUpMenu(): boolean;

    /** Which tray events and data this backend delivers here. On Linux,
     * clicks need a StatusNotifier host (the AppIndicator fallback reports
     * none). */
    static capabilities(): TrayCapabilities;

    /** Attach a frameless, non-activating popover window to this tray icon
     * (the classic menu-bar-app pattern). The returned panel toggles on tray
     * click, is positioned under the icon via {@linkcode Tray.getBounds}, and
     * hides when it loses focus.
     *
     * Convenience built on the primitives; for full control create a
     * `frameless` + `noActivate` {@linkcode BrowserWindow} yourself.
     *
     * ```ts
     * const tray = new Deno.Tray();
     * tray.setIcon(iconBytes);
     * const panel = tray.attachPanel({ url: "https://localhost:8000/panel" });
     * panel.window.bind("doThing", async () => { ... });
     * ```
     *
     * Pass a string as shorthand for `{ url }`. A click with a modifier
     * held (Ctrl-click, say) doesn't toggle it: it is the app's own (where
     * the OS reports the keys, `Tray.capabilities().trayModifiers`: not a
     * Linux tray host). On
     * Linux the icon position can't be queried: the panel opens at the
     * click that opened it where the tray host says where (a
     * StatusNotifier host), else at its last position. On Wayland the panel
     * is a layer-shell `overlay` window where the compositor has
     * layer-shell (`windowCapabilities().layerShell`: KDE Plasma, wlroots),
     * the only way it stays on top, out of the taskbar and where it is put;
     * elsewhere (GNOME) the compositor places it. */
    attachPanel(options: TrayPanelOptions | string): TrayPanel;

    /** Remove the tray icon from the OS status area. The instance must
     * not be used after this call. */
    destroy(): void;

    [Symbol.dispose](): void;

    addEventListener<K extends keyof TrayEventMap>(
      type: K,
      listener: (this: Tray, ev: TrayEventMap[K]) => any,
      options?: boolean | AddEventListenerOptions,
    ): void;
    addEventListener(
      type: string,
      listener: EventListenerOrEventListenerObject,
      options?: boolean | AddEventListenerOptions,
    ): void;
    removeEventListener<K extends keyof TrayEventMap>(
      type: K,
      listener: (this: Tray, ev: TrayEventMap[K]) => any,
      options?: boolean | EventListenerOptions,
    ): void;
    removeEventListener(
      type: string,
      listener: EventListenerOrEventListenerObject,
      options?: boolean | EventListenerOptions,
    ): void;
  }

  /** App-level events of a `deno desktop` app: deep links and files the
   * OS hands the app, and launches forwarded by a second instance.
   *
   * A deep link is a URL with one of the schemes the app registers
   * (`desktop.app.deepLinks` in `deno.json`, e.g. `["acme"]` for
   * `acme://…`). `http` / `https` links are delivered the same way, to
   * every app: the OS sends them to an app it knows as a browser (see
   * {@linkcode Deno.desktop.defaultBrowser}), and anything that starts the
   * app can pass one. How a link reaches the app depends on the OS:
   *
   * - macOS routes links (and files opened with the app) to the running app:
   *   `"openurl"` / `"openfile"`, including the link that launched it.
   * - Windows and Linux start a new process with the link or file in its
   *   arguments. At a cold start it is in {@linkcode Deno.desktop.launchUrls}
   *   / {@linkcode Deno.desktop.launchFiles}. While the app runs, with
   *   `desktop.app.singleInstance` on, the new process forwards its
   *   arguments to the running one (`"secondinstance"`) and exits; without
   *   it a second instance starts.
   *
   * Events that arrive before the app listens are held until the first
   * listener for that type is added (or its `on…` handler set), then
   * delivered to it. So add listeners at startup, and read `launchUrls`
   * there too:
   *
   * ```ts
   * for (const url of Deno.desktop.launchUrls) route(url);
   * Deno.desktop.addEventListener("openurl", (e) => route(e.detail.url));
   * Deno.desktop.addEventListener("secondinstance", (e) => {
   *   for (const url of e.detail.urls) route(url);
   * });
   * ```
   *
   * **Everything delivered here is untrusted input.** Any program running as
   * the same user can start the app with arbitrary arguments, open any URL
   * with it, or forward a launch to it. Check the URL's scheme and validate
   * the rest before acting on it, and don't treat a path as one the user
   * chose.
   *
   * @category Desktop
   */
  export namespace desktop {
    /** The `remoteAddr` of a request that reached the app's server through
     * the desktop runtime: the page's requests (bridged from the app origin's
     * custom scheme) and the page's WebSockets (through the relay at
     * `DENO_DESKTOP_WS_ORIGIN`). There is no peer address, only the in-process
     * listener's name. `Deno.serve` reports it as `info.remoteAddr`; a
     * `node:http` server sees `req.socket.remoteAddress === "memory:<name>"`.
     * Gate desktop-only endpoints on the transport:
     *
     * ```ts
     * Deno.serve((req, info) => {
     *   const addr = info.remoteAddr as Deno.Addr | Deno.desktop.MemoryAddr;
     *   if (addr.transport !== "memory") return new Response(null, { status: 403 });
     *   // ...
     * });
     * ```
     *
     * Such a request's `request.url` is `http+memory://<origin host>/...`.
     * A `Location`, `Content-Location` or `Refresh` response header with an
     * absolute `http+memory://` URL (a redirect built from `request.url`) is
     * rewritten onto the app origin (`DENO_DESKTOP_APP_ORIGIN`) before the
     * page sees it; other headers and bodies are not, so build URLs for the
     * page from `DENO_DESKTOP_APP_ORIGIN`. The serve address
     * (`DENO_SERVE_ADDRESS=memory:<name>`) is not inherited by child
     * processes.
     *
     * @category Desktop
     */
    export interface MemoryAddr {
      transport: "memory";
      /** The in-process listener the request arrived on. */
      name: string;
    }

    /** Detail of a `Deno.desktop` `"menuclick"` event: a click on an
     * application-menu item. */
    export interface AppMenuClickDetail {
      /** The clicked item's `id`. */
      id: string;
      /** The id of the window whose `setApplicationMenu` installed the menu.
       * That window may have closed: on macOS the menu bar keeps its menu. */
      windowId: number;
    }

    /** Detail of an `"openurl"` event. */
    export interface OpenUrlDetail {
      /** The URL as the OS delivered it (not validated): a deep link, or an
       * `http` / `https` link. */
      url: string;
    }

    /** Detail of an `"openfile"` event. */
    export interface OpenFileDetail {
      /** Absolute filesystem path of the opened file. */
      path: string;
    }

    /** Detail of a `"secondinstance"` event. */
    export interface SecondInstanceDetail {
      /** The second launch's arguments, after the executable name. */
      args: string[];
      /** The second launch's working directory. */
      cwd: string;
      /** The links in `args`: absolute URLs with a registered scheme, or
       * `http` / `https` URLs. After a `--` (an OS launch, `"<exe>" --
       * "%1"`) only a single argument counts. */
      urls: string[];
      /** The existing paths in `args` (relative ones resolved against
       * `cwd`, and `file:` URLs), as absolute paths. */
      files: string[];
    }

    /** How the user set up title bars
     * ({@linkcode Deno.desktop.titleBarPreferences}), for an app that hides
     * its title bar and draws its own: put the window buttons where the
     * user's other windows have them, and make a double click on the drag
     * region do what a double click on a title bar does. Windows with a frame
     * already follow these settings. */
    export interface TitleBarPreferences {
      /** The buttons on each side of the title, in order: `"close"`,
       * `"minimize"`, `"maximize"`, and the app's own menu or icon
       * (`"appmenu"`, `"menu"`, `"icon"`). */
      buttons: {
        left: TitleBarButton[];
        right: TitleBarButton[];
      };
      /** Where the close button is (with none, the side with the other
       * buttons). macOS: always `"left"`; Windows: always `"right"`. */
      side: "left" | "right";
      /** What a double click on a title bar does. macOS: System Settings'
       * "Double-click a window's title bar to" (Zoom / Fill read
       * `"maximize"`); Windows: `"maximize"`; Linux: GNOME's
       * `action-double-click-titlebar` as the desktop's portal reports it
       * (Plasma's portal reports KWin's). `"shade"` rolls the window up. */
      doubleClick:
        | "maximize"
        | "minimize"
        | "shade"
        | "lower"
        | "menu"
        | "none";
      /** The colour scheme the user picked. */
      colorScheme: "light" | "dark" | "no-preference";
      /** The accent colour as `"#rrggbb"`, or `null` when there is none. */
      accentColor: string | null;
      /** The title bar font (Linux, e.g. `"Cantarell Bold 11"`), or `null`. */
      font: string | null;
      /** Where the button layout came from: Linux reads xdg-desktop-portal's
       * Settings first (`"portal"`), then GSettings (`"gsettings"`), else
       * GTK's defaults (`"default"`); `"os"` on macOS and Windows. */
      source: "portal" | "gsettings" | "default" | "os";
    }

    /** A title bar button. */
    export type TitleBarButton =
      | "close"
      | "minimize"
      | "maximize"
      | "appmenu"
      | "menu"
      | "icon";

    /** What this session provides
     * ({@linkcode Deno.desktop.platformFeatures}), probed from the session
     * itself, never guessed from the desktop's name. A feature the session
     * lacks is reported, with a reason. */
    export interface PlatformFeatures {
      /** `"unknown"` on an OS laufey has no probe for. */
      os: "linux" | "macos" | "windows" | "unknown";
      /** Linux: `XDG_SESSION_TYPE` as set (`"tty"` is an ssh or console
       * session), `"unknown"` when unset. A graphical one names the display
       * that is there: `"x11"` when `XDG_SESSION_TYPE` is `wayland` but only
       * `$DISPLAY` is set (as after GDM's autologin into an Xorg session),
       * and the other way round. Never made graphical by `$DISPLAY` or
       * `$WAYLAND_DISPLAY` alone. `null` elsewhere. */
      sessionType: "wayland" | "x11" | "tty" | "unknown" | null;
      /** `XDG_CURRENT_DESKTOP` as set: a hint for wording only. `null`
       * without env access to it (`--allow-env`); the reasons then name no
       * desktop either (neutral wording). */
      desktopHint: string | null;
      /** Linux: a D-Bus session bus answered. */
      sessionBus: boolean;
      /** A tray icon can be seen: on Linux, a StatusNotifierWatcher runs
       * (or an XEmbed tray on X11) and the appindicator library loads.
       * Followed live: a host that starts later counts at once. */
      trayHost: boolean;
      /** Why not, when `trayHost` is false. */
      trayReason: string | null;
      /** The tray icon reports clicks (`false` on Linux). */
      trayClicks: boolean;
      /** The tray tooltip shows (on Linux as the indicator's title). */
      trayTooltip: boolean;
      /** Linux: the Secret Service's state, read without starting it or
       * asking it to unlock. `"locked"` also covers a missing default
       * keyring; `"activatable"` is installed but not running. `"os"` on
       * macOS and Windows (Keychain, DPAPI). */
      secretService:
        | "available"
        | "locked"
        | "activatable"
        | "absent"
        | "no-session-bus"
        | "os";
      /** Someone could answer an unlock prompt here: `sessionType` x11 or
       * wayland with a display and, where logind can say, an active x11 /
       * wayland logind session (a display alone, as under Xvfb, never
       * counts); for gnome-keyring, its prompter too. */
      secretServicePrompt: boolean;
      /** Linux, where CEF's cookie store would use KWallet (a KDE desktop by
       * Chromium's own rule): `"open"` (kwalletd runs and its local wallet
       * is open: the only state that hands out the key), `"closed"`,
       * `"disabled"` or `"not-running"`, read without starting kwalletd.
       * `null` elsewhere, and without env access to `XDG_CURRENT_DESKTOP`
       * (`--allow-env`), as it would name the desktop. */
      kwallet: "open" | "closed" | "disabled" | "not-running" | null;
      /** Linux: the server that owns `org.freedesktop.Notifications` now
       * (its name; `"unknown"` when it doesn't say), or `null` when nothing
       * does. The Notification portal's version is no proof notifications
       * show: Sway with no daemon offers it. `null` elsewhere. */
      notificationServer: string | null;
      /** Why notifications may not show when `notificationServer` is null on
       * Linux (no server; one D-Bus can start, tried when notifications are
       * first used: the notification permission is then `"unsupported"` if
       * it fails to start). `null` otherwise. */
      notificationReason: string | null;
      /** Linux: the xdg-desktop-portal interfaces the session offers, by
       * version (`Notification`, `FileChooser`, `GlobalShortcuts`,
       * `Settings`). An interface the portal lacks is absent. */
      portalVersions: Record<string, number>;
      /** CEF: `"basic"` when the key that encrypts cookies on disk is fixed
       * (cookies are obfuscated, not protected by the OS): always on macOS,
       * where CEF runs with Chromium's mock keychain, and on Linux when no
       * one could hand out the OS key (a locked Secret Service with no one
       * to answer its unlock prompt, or a KWallet that isn't open) and the
       * profile holds no cookies encrypted with the OS key, so Chromium was
       * started with `--password-store=basic` instead of waiting for the
       * key. Otherwise `"os"` (Windows' DPAPI; on Linux the OS keystore, or
       * Chromium's own fallback when there is none). A Linux profile that
       * holds cookies encrypted with the OS key is never switched to basic,
       * which would make Chromium delete them: it stays `"os"` and waits
       * for the key (`cookieEncryptionWait`). `null` on the WebView
       * backends. */
      cookieEncryption: "os" | "basic" | null;
      /** CEF on Linux: why this launch keeps the OS key although no one may
       * be able to unlock it (the profile holds cookies encrypted with the
       * OS key, which basic would delete). Requests that carry cookies wait
       * until the keyring is unlocked or the wallet opened. Without env
       * access to `XDG_CURRENT_DESKTOP` a KWallet reason reads "the system
       * keyring can't hand out the key in this session". `null`
       * otherwise. */
      cookieEncryptionWait: string | null;
      /** CEF on Linux: the Chromium sandbox web content runs in:
       * `"namespace"` (unprivileged user namespaces), `"setuid"` (the
       * `chrome-sandbox` helper), `"chromium"` (on; the probe could not run,
       * so Chromium picked the layer) or `"off"` (neither is available: a
       * tarball or AppImage on Ubuntu 23.10 and later, or root). `null` on
       * other platforms and backends. */
      sandbox: "namespace" | "setuid" | "chromium" | "off" | null;
      /** CEF on Linux: why the host chose that sandbox mode (what it found:
       * user namespaces, the helper, root). `null` otherwise. */
      sandboxReason: string | null;
      /** What holds the app's own process to its baked permissions besides
       * the runtime's checks: `"kernel"` (the kernel sandbox: native code
       * and child processes are held too), `"headless-only"` (the web engine
       * can't run inside the kernel sandbox here, so the app's own process
       * isn't confined: CEF on macOS, CEF on a Linux machine with only
       * Chromium's setuid sandbox helper) or `"none"` (off, a development
       * build, nothing to narrow, or a system without an enforcer for
       * desktop apps). Not {@linkcode PlatformFeatures.sandbox}, which is
       * the Chromium sandbox web content runs in. `null` on a runtime that
       * made no decision. */
      kernelSandbox: "kernel" | "headless-only" | "none" | null;
      /** Why {@linkcode PlatformFeatures.kernelSandbox} is what it is.
       * `null` when that is. */
      kernelSandboxReason: string | null;
      /** Linux: how notifications are sent: `"portal"` (xdg-desktop-portal's
       * Notification interface, with the app's id registered and its
       * `<app id>.desktop` installed, as a `.deb` or `.rpm` does) or
       * `"freedesktop"` (`org.freedesktop.Notifications` itself). `null`
       * with no notification server, and elsewhere. */
      notificationTransport: "portal" | "freedesktop" | null;
      /** Linux: a click on a notification starts the app when it isn't
       * running (the portal transport and the app's D-Bus service file, which
       * a `.deb` or `.rpm` installs). `null` elsewhere: macOS and Windows
       * always can. */
      notificationColdStart: boolean | null;
      /** Why not, when `notificationColdStart` is false. */
      notificationColdStartReason: string | null;
      /** Linux: a scheduled notification is posted while the app is closed
       * (a systemd user manager runs: each one gets a transient user timer).
       * Without one it is posted while the app runs, or at its next launch.
       * `null` elsewhere: macOS and Windows always post it. */
      notificationScheduleWhileClosed: boolean | null;
      /** Why not, when `notificationScheduleWhileClosed` is false. */
      notificationScheduleReason: string | null;
      /** Linux: the running notification server's capabilities
       * (`GetCapabilities`: `"actions"`, `"body-markup"`, `"persistence"`,
       * …). Without `"actions"` no action button or click is offered. `null`
       * with no server running, and elsewhere. */
      notificationServerCapabilities: string[] | null;
      /** How {@linkcode Deno.Dock.setBadge}'s badge shows: `"dock"`
       * (macOS), `"overlay"` (Windows: the taskbar button's overlay icon),
       * `"launcher-entry"` (Linux: a count on the app's launcher, where a
       * dock reads `com.canonical.Unity.LauncherEntry`: Ubuntu's dock, Dash
       * to Dock, Plasma's task manager) or `"title"` (a `"(N) "` prefix on
       * the window titles: Windows where the overlay can't show, Linux
       * otherwise, and a badge that isn't a number). `null` where the
       * backend can't say. */
      badge: "dock" | "overlay" | "launcher-entry" | "title" | null;
      /** When `badge` is `"title"`: why no overlay (Windows: small taskbar
       * buttons, no taskbar) or launcher (Linux) shows it. */
      badgeReason: string | null;
      /** How {@linkcode Deno.Dock.setProgress}'s bar shows: `"dock"`
       * (macOS: drawn on the Dock tile), `"taskbar"` (Windows: the taskbar
       * button's progress) or `"launcher-entry"` (Linux: the launcher's,
       * where a dock reads `com.canonical.Unity.LauncherEntry`). `null` on
       * Linux without such a dock, and where the backend can't say. */
      progress: "dock" | "taskbar" | "launcher-entry" | null;
      /** Linux, when `progress` is `null`: why no launcher shows it. */
      progressReason: string | null;
      /** Linux: the chooser a file dialog uses: `"portal"`
       * (xdg-desktop-portal's FileChooser, the desktop's own dialog) or
       * `"gtk"` (GTK's chooser: the portal has no FileChooser, or
       * `LAUFEY_FILE_CHOOSER=gtk`). `null` elsewhere. */
      fileChooser: "portal" | "gtk" | null;
      /** Why GTK's, when `fileChooser` is `"gtk"`; otherwise `null`. */
      fileChooserReason: string | null;
      /** Linux: the compositor blurs behind translucent windows (KWin's
       * Blur effect): `"kwin-wayland"` or `"kwin-x11"`, or `null`. Probed
       * on every call. Whether this backend can use it is
       * {@linkcode WindowCapabilities.blur}. `null` elsewhere. */
      windowBlur: "kwin-wayland" | "kwin-x11" | null;
      /** Why not, when `windowBlur` is `null` on Linux; otherwise `null`. */
      windowBlurReason: string | null;
      /** Linux: `"security-keys"` when passkeys with USB security keys work
       * (`liblaufey_webauthn.so` is installed beside the backend host and
       * can list HID devices), otherwise `null`. `null` elsewhere (macOS
       * and Windows use the OS passkey API). */
      passkeys: "security-keys" | null;
      /** Why not, when `passkeys` is `null` on Linux; otherwise `null`. */
      passkeysReason: string | null;
      /** Window capability flags echoed on the platform features snapshot. */
      window?: {
        showInactive: boolean;
        visibleOnFullScreen: boolean;
      };
    }

    /** What this backend can do on this OS
     * ({@linkcode Deno.desktop.windowCapabilities}). A method for a feature
     * reported `false` changes nothing (and returns `false` where it returns
     * a boolean): Linux has no title bar styles and, as backdrops, only
     * KWin's blur, CEF no backdrops, Wayland can't place windows. */
    export interface WindowCapabilities {
      /** maximize / minimize / fullscreen. */
      state: boolean;
      /** The `maximize` … `leavefullscreen` events. */
      stateEvents: boolean;
      /** setMinimumSize / setMaximumSize. */
      sizeConstraints: boolean;
      screens: boolean;
      /** The `"displaychanged"` event. */
      displayEvents: boolean;
      titleBarHidden: boolean;
      titleBarHiddenInset: boolean;
      windowButtonPosition: boolean;
      mica: boolean;
      acrylic: boolean;
      tabbed: boolean;
      vibrancy: boolean;
      /** `setVibrancy(material, { state })` is honoured (macOS). */
      vibrancyState: boolean;
      /** `setVibrancy(material, { cornerRadius })` rounds to exactly that
       * radius (macOS). */
      vibrancyCornerRadius: boolean;
      /** getNormalBounds tracks the bounds to return to. */
      normalBounds: boolean;
      /** {@linkcode quitOnLastWindowClosed} works. */
      keepAlive: boolean;
      /** setPosition / setBounds can move the window (not on Wayland). */
      setPosition: boolean;
      /** The `dragenter` / `dragover` / `dragleave` / `drop` window events
       * fire. */
      fileDrop: boolean;
      /** `dragenter` / `dragover` already carry the paths (not on WebView2,
       * which reveals them only on the drop). */
      fileDropEnterPaths: boolean;
      /** {@linkcode BrowserWindow.startDrag} works. */
      fileDragOut: boolean;
      /** {@linkcode Deno.desktop.dialog} works. */
      fileDialogs: boolean;
      /** One open dialog can pick files and directories (macOS). */
      fileDialogFilesAndDirectories: boolean;
      /** A dialog given a window is modal to it (a sheet on macOS); not on
       * CEF for Linux. */
      fileDialogModal: boolean;
      /** {@linkcode Deno.desktop.dialog.showMessageBox} works, with no
       * window open too (not on Winit). */
      messageDialogs: boolean;
      /** `setBackgroundMaterial("blur")` works: the compositor blurs behind
       * the window (KWin's blur on KDE Plasma, Wayland and X11; the WebView
       * backend only). */
      blur: boolean;
      /** {@linkcode BrowserWindow.setIgnoreMouseEvents} works. */
      clickThrough: boolean;
      /** ... and its `forward` option (macOS). */
      clickThroughForward: boolean;
      /** {@linkcode BrowserWindow.setHitRegion} works. */
      hitRegion: boolean;
      /** {@linkcode BrowserWindow.setVisibleOnAllWorkspaces} works. */
      visibleOnAllWorkspaces: boolean;
      /** ... and its `visibleOnFullScreen` option (macOS). */
      visibleOnFullScreen: boolean;
      /** {@linkcode BrowserWindow.setSkipTaskbar} works. */
      skipTaskbar: boolean;
      /** `setAlwaysOnTop(true, level)` tells the levels apart (macOS). */
      alwaysOnTopLevels: boolean;
      /** A `transparent: true` window shows what is behind it. */
      transparent: boolean;
      /** An `overlay: true` window is a wlr-layer-shell surface. */
      layerShell: boolean;
      /** `setPosition` on an `overlay: true` window takes screen coordinates
       * and anchors it to the nearest edges of its display, clear of the
       * panels. */
      layerShellEdgeAnchor: boolean;
      /** {@linkcode Dock.setActivationPolicy} works (macOS). */
      activationPolicy: boolean;
      /** `noActivate: true` makes a real non-activating panel. On Linux
       * Wayland only an `overlay: true` window (a layer surface) is one, so
       * it is reported only where `layerShell` is. */
      nonActivating: boolean;
      /** {@linkcode Deno.desktop.speech} speaks through the OS engine (the
       * engine may still be missing: Linux without speech-dispatcher). */
      textToSpeech: boolean;
      /** {@linkcode BrowserWindow.setTitleVisibility} can hide the title
       * (macOS, Windows, and Linux where GTK draws the title bars). */
      titleVisibility: boolean;
      /** {@linkcode BrowserWindow.setToolbarStyle} works (macOS 11+). */
      toolbarStyle: boolean;
      /** {@linkcode windowOrder} answers: macOS, Windows, and Linux on X11
       * (no Wayland compositor tells a client how windows are stacked). */
      windowOrder: boolean;
      /** {@linkcode pointer} answers: macOS, Windows, and Linux on X11 (a
       * Wayland client learns where the pointer is only inside its own
       * windows). */
      pointer: boolean;
      /** OS-attached child windows (`BrowserWindowOptions.parent`) work with
       * z-ordering above the parent and positioning: macOS, Windows, and
       * Linux on X11 (false on Wayland where clients cannot position windows). */
      childWindow: boolean;
      /** Native OS speech recognition ({@linkcode Deno.desktop.speechRecognition})
       * is supported on this platform (macOS `SFSpeechRecognizer`, Windows WinRT
       * `SpeechRecognizer`). */
      speechRecognition: boolean;
      /** {@linkcode BrowserWindow.showInactive} shows a window without
       * activating the application or stealing keyboard focus. */
      showInactive: boolean;
      /** **denext extension** (Brainwires/deno, not upstream Deno):
       * {@linkcode BrowserWindow.nativeTree} works, and the batch format
       * version it takes (`1`: "NTB1"); `null` on a backend without a
       * native tree (every backend but `gpui`). Absent on runtimes that
       * don't know the native tree. */
      nativeTree?: { version: number } | null;
    }

    /** The pointer, as {@linkcode pointer} reports it. */
    export interface PointerState {
      /** Where the pointer is on the screen, in the coordinates of
       * {@linkcode BrowserWindow.getPosition} and {@linkcode screens}. */
      x: number;
      y: number;
      /** The mouse buttons held, as the bits of a DOM `MouseEvent.buttons`:
       * `1` the primary button (the one that clicks, whichever side the
       * user put it on), `2` the secondary, `4` the middle one. */
      buttons: number;
      /** The {@linkcode BrowserWindow.windowId} of the app's window a click
       * at that point would go to: the window that is on top there, counting
       * every application's windows. `null` over another application's
       * window, the desktop, a menu, or a window that lets clicks through
       * ({@linkcode BrowserWindow.setIgnoreMouseEvents}). */
      windowId: number | null;
    }

    /** A voice of {@linkcode speech.voices}. */
    export interface SpeechVoice {
      id: string;
      name: string;
      /** BCP 47, e.g. `"en-US"`. */
      lang: string;
      default: boolean;
    }

    /** Text to speech through the OS engine: AVSpeechSynthesizer (macOS),
     * SAPI (Windows), speech-dispatcher (Linux). One utterance at a time. */
    export const speech: {
      /** Speak `text`. Resolves when it ends, also when {@linkcode stop} or a
       * later `speak()` cut it off. Rejects with
       * {@linkcode Deno.errors.NotSupported} where there is no engine
       * (Linux without speech-dispatcher), and with a `TypeError` for an
       * empty text or one over 32 KiB. */
      speak(
        text: string,
        options?: {
          /** An `id` from {@linkcode voices}. */
          voice?: string;
          lang?: string;
          /** 0.1–10, 1 is normal. */
          rate?: number;
          /** 0–2, 1 is normal. */
          pitch?: number;
          /** 0–1. */
          volume?: number;
        },
      ): Promise<void>;
      /** Stop speaking. */
      stop(): void;
      /** The installed voices. */
      voices(): Promise<SpeechVoice[]>;
    };

    /** Streaming event from {@linkcode Deno.desktop.speechRecognition}.
     *
     * @category Desktop
     * @experimental
     */
    export type SpeechRecognitionEvent =
      | {
        type: "result";
        transcript: string;
        isFinal: boolean;
        confidence?: number;
      }
      | { type: "error"; code: string; message: string }
      | { type: "end" };

    /** Native OS speech-to-text recognition (`SFSpeechRecognizer` on macOS,
     * WinRT `SpeechRecognizer` on Windows).
     *
     * @category Desktop
     * @experimental
     */
    export const speechRecognition: {
      /** Start live speech recognition. */
      start(options?: {
        lang?: string;
        onDeviceOnly?: boolean;
        interimResults?: boolean;
      }): void;
      /** Stop active speech recognition. */
      stop(): void;
      /** Supported BCP-47 locales. */
      locales(): Promise<string[]>;
      /** Subscribe to streaming transcript / error / end events. Returns an unsubscribe function. */
      onEvent(listener: (event: SpeechRecognitionEvent) => void): () => void;
    };

    /** A file-type filter of a file dialog: a label and extensions without
     * the dot (`"*"` matches any file). */
    export interface FileFilter {
      name: string;
      extensions: string[];
    }

    /** Options shared by {@linkcode Deno.desktop.dialog} functions. */
    export interface FileDialogOptions {
      /** The window the dialog is modal to (a sheet on macOS). Default: an
       * app-level dialog. */
      // deno-lint-ignore no-explicit-any
      window?: BrowserWindow<any> | number;
      /** The dialog's title (on macOS shown as the panel's message line). */
      title?: string;
      /** A directory to start in, or a file path: an open dialog starts in
       * its directory, a save dialog also proposes its name. */
      defaultPath?: string;
      /** The accept button's label ("Import"). */
      buttonLabel?: string;
      /** File-type filters. Windows and Linux show them as a type menu;
       * macOS allows the union of every filter's extensions. */
      filters?: FileFilter[];
      /** Closes the dialog (the promise rejects with the signal's reason). */
      signal?: AbortSignal;
    }

    /** Options of {@linkcode Deno.desktop.dialog.showOpenDialog}. */
    export interface OpenDialogOptions extends FileDialogOptions {
      /** `openFile` (the default), `openDirectory` (the folder dialog; with
       * `openFile` too, either, on macOS only), `multiSelections`,
       * `showHiddenFiles`. */
      properties?: Array<
        "openFile" | "openDirectory" | "multiSelections" | "showHiddenFiles"
      >;
    }

    /** Options of {@linkcode Deno.desktop.dialog.showSaveDialog}. */
    export interface SaveDialogOptions extends FileDialogOptions {
      properties?: Array<"showHiddenFiles">;
    }

    /** Options of {@linkcode Deno.desktop.dialog.showMessageBox}
     * (Electron's names). */
    export interface MessageBoxOptions {
      /** The main line (required). */
      message: string;
      /** Smaller text under it. */
      detail?: string;
      /** The window title where the OS shows one (not on macOS, whose alerts
       * have no title bar). */
      title?: string;
      /** The icon: `"warning"`, `"error"`, or the information icon
       * (`"info"`, also for `"none"` and `"question"`). */
      type?: "none" | "info" | "question" | "warning" | "error";
      /** The labels, at most 16; none is one "OK". Each OS places them its
       * own way (macOS stacks the first rightmost). */
      buttons?: string[];
      /** The button Return presses (default: the first). */
      defaultId?: number;
      /** The button Escape presses, and the close button on Windows and
       * Linux. Without one, Escape dismisses the box on Windows and Linux
       * (`cancelled: true`) and does nothing on macOS. */
      cancelId?: number;
      /** The window to be modal to (or pass it first). */
      // deno-lint-ignore no-explicit-any
      window?: BrowserWindow<any> | number;
    }

    /** What {@linkcode Deno.desktop.dialog.showMessageBox} resolves with. */
    export interface MessageBoxReturnValue {
      /** The pressed button's index; for a box dismissed without a button,
       * `cancelId` (or `-1` without one). */
      response: number;
      /** Dismissed without pressing a button: Escape or the close button
       * with no `cancelId`, or the app quitting. */
      cancelled: boolean;
    }

    /**
     * The OS's own file dialogs: `NSOpenPanel` / `NSSavePanel` on macOS,
     * `IFileOpenDialog` / `IFileSaveDialog` on Windows,
     * `GtkFileChooserNative` on Linux (through the xdg-desktop-portal when
     * GTK uses it: inside Flatpak / Snap, or with `GTK_USE_PORTAL=1`). The
     * same dialog on every backend of an OS, CEF included. The dialog runs
     * on the UI thread; the runtime never blocks on it.
     *
     * Both take an optional window first, as Electron's `dialog` does:
     * `showOpenDialog(win, options)` is `showOpenDialog({ ...options,
     * window: win })`. One file dialog is open at a time: another call
     * meanwhile rejects with `Deno.errors.Busy`. They reject with a
     * `TypeError` for wrong options and with an `Error` when the OS can't
     * show the dialog (or the backend has none: Winit;
     * {@linkcode windowCapabilities}`().fileDialogs`).
     *
     * Not available in workers.
     *
     * @category Desktop
     * @experimental
     */
    export const dialog: {
      /** Absolute paths of the chosen files / directories, or `null` when
       * the user cancelled. */
      showOpenDialog(options?: OpenDialogOptions): Promise<string[] | null>;
      showOpenDialog(
        // deno-lint-ignore no-explicit-any
        window: BrowserWindow<any>,
        options?: OpenDialogOptions,
      ): Promise<string[] | null>;
      /** The absolute path to save to, or `null` when the user cancelled.
       * The OS asks before replacing an existing file. */
      showSaveDialog(options?: SaveDialogOptions): Promise<string | null>;
      showSaveDialog(
        // deno-lint-ignore no-explicit-any
        window: BrowserWindow<any>,
        options?: SaveDialogOptions,
      ): Promise<string | null>;
      /** The OS's own message box with your button labels (laufey API 54):
       * `NSAlert` on macOS, `TaskDialogIndirect` on Windows,
       * `GtkMessageDialog` on Linux. Given a window it is modal to it (a
       * sheet on macOS; app-modal on CEF for Linux); without one it is
       * app-modal and works with no window open (a tray app, a quit guard),
       * bringing the app to the front. Several may be open at once; the
       * runtime never blocks on them. Rejects with a `TypeError` /
       * `RangeError` for wrong options and with an `Error` when it can't be
       * shown ({@linkcode windowCapabilities}`().messageDialogs`). */
      showMessageBox(
        options: MessageBoxOptions,
      ): Promise<MessageBoxReturnValue>;
      showMessageBox(
        // deno-lint-ignore no-explicit-any
        window: BrowserWindow<any>,
        options: MessageBoxOptions,
      ): Promise<MessageBoxReturnValue>;
    };

    /** What {@linkcode Deno.desktop.clipboard} supports on this backend /
     * OS. */
    export interface ClipboardCapabilities {
      text: boolean;
      html: boolean;
      image: boolean;
      formats: boolean;
      /** The `"change"` event fires. */
      changeEvents: boolean;
    }

    /** The system clipboard: text, HTML and PNG images. See
     * {@linkcode Deno.desktop.clipboard}.
     *
     * Reading it (`readText`, `readHTML`, `readImage`, `availableFormats`)
     * and listening for `"change"` need `--allow-sys` (unscoped): they throw
     * / reject with `Deno.errors.NotCapable` without it. Writing needs no
     * permission. */
    export interface DesktopClipboard extends EventTarget {
      capabilities(): ClipboardCapabilities;
      /** The clipboard's text, or `""` when it holds none. */
      readText(): Promise<string>;
      /** Replace the clipboard with `text` (`""` clears it). */
      writeText(text: string): Promise<void>;
      /** The clipboard's HTML (a fragment or a document, as the source app
       * wrote it), or `""` when it holds none. */
      readHTML(): Promise<string>;
      /** Replace the clipboard with `html`, plus `text` as the plain-text
       * alternative other apps paste. Rejects with `Deno.errors.NotSupported`
       * where the clipboard has no HTML. */
      writeHTML(html: string, text?: string): Promise<void>;
      /** The clipboard's image as PNG bytes (converted from TIFF, a DIB or
       * any other image format the clipboard holds), or `null`. */
      readImage(): Promise<Uint8Array | null>;
      /** Replace the clipboard with a PNG image (also offered as TIFF on
       * macOS, `CF_DIBV5` on Windows, every gdk-pixbuf format on Linux).
       * Rejects with a `TypeError` for bytes that aren't a PNG. */
      writeImage(png: Uint8Array): Promise<void>;
      /** The kinds of content on the clipboard as MIME types:
       * `"text/plain"`, `"text/html"`, `"image/png"` (any image),
       * `"text/uri-list"` (files), `"text/rtf"`. Empty for an empty
       * clipboard. */
      availableFormats(): Promise<string[]>;
      /** Fired when the clipboard changes, this app's own writes included.
       * The OS watcher runs only while a listener is set: macOS has no
       * notification, so the pasteboard's change count is polled twice a
       * second; Windows uses `AddClipboardFormatListener`; Linux GTK's
       * `owner-change` (X11 needs the XFixes extension; on Wayland GTK only
       * hears of changes while one of the app's windows has focus). */
      onchange: ((this: DesktopClipboard, ev: Event) => any) | null;
      addEventListener(
        type: "change",
        listener: (this: DesktopClipboard, ev: Event) => any,
        options?: boolean | AddEventListenerOptions,
      ): void;
      addEventListener(
        type: string,
        listener: EventListenerOrEventListenerObject,
        options?: boolean | AddEventListenerOptions,
      ): void;
      removeEventListener(
        type: "change",
        listener: (this: DesktopClipboard, ev: Event) => any,
        options?: boolean | EventListenerOptions,
      ): void;
      removeEventListener(
        type: string,
        listener: EventListenerOrEventListenerObject,
        options?: boolean | EventListenerOptions,
      ): void;
    }

    /**
     * The system clipboard with rich formats (`navigator.clipboard` stays the
     * web's text-only API).
     *
     * Every read is capped at 64 MiB (a bigger content reads as absent) and
     * rejects if the app owning the clipboard doesn't answer within a few
     * seconds. Formats per OS: macOS `NSPasteboard` (string, HTML, PNG and
     * TIFF), Windows `CF_UNICODETEXT`, `HTML Format` (the `CF_HTML` header is
     * stripped on read), the registered `PNG` format and `CF_DIBV5`, Linux
     * the GTK `CLIPBOARD` selection (`text/html`, `image/png` and every
     * gdk-pixbuf format). On the Winit backend only text is available.
     *
     * Not available in workers.
     *
     * @category Desktop
     * @experimental
     */
    export const clipboard: DesktopClipboard;

    /** What {@linkcode Deno.desktop.shortcuts} can do here. */
    export interface ShortcutCapabilities {
      /** Registering can bind system-wide shortcuts in this session. */
      globalShortcuts: boolean;
      /** The user approves each shortcut and may pick another trigger
       * (the XDG GlobalShortcuts portal on Wayland). */
      userBinds: boolean;
    }

    /** The detail of a `"shortcut"` event: the canonical accelerator the
     * registration resolved with. */
    export interface ShortcutEventDetail {
      accelerator: string;
    }

    /** System-wide keyboard shortcuts. See
     * {@linkcode Deno.desktop.shortcuts}. */
    export interface DesktopShortcuts extends EventTarget {
      capabilities(): ShortcutCapabilities;
      /** Bind `accelerator` system-wide. Resolves with its canonical form
       * (`"CommandOrControl+Shift+K"` → `"Ctrl+Shift+K"`, or
       * `"Shift+Super+K"` on macOS), which `callback` and the `"shortcut"`
       * event receive on each press.
       *
       * Rejects (the error's `code` names the case) with a `TypeError` for an
       * accelerator that doesn't parse or a printable key without a modifier
       * other than Shift (`"invalid"`), `Deno.errors.AlreadyExists` when
       * another application holds the combination (`"conflict"`) or this app
       * registered it already (`"already_registered"`),
       * `Deno.errors.NotSupported` where there are no global shortcuts
       * (`"not_supported"`), `Deno.errors.PermissionDenied` when the user
       * declined it (`"denied"`, the Wayland portal), or an `Error`
       * (`"failed"`).
       *
       * Needs `--allow-sys` (unscoped): rejects with
       * `Deno.errors.NotCapable` without it. */
      register(
        accelerator: string,
        callback?: (accelerator: string) => void,
      ): Promise<string>;
      /** Release a shortcut this app registered (any spelling). False if it
       * wasn't registered. */
      unregister(accelerator: string): boolean;
      /** Release every shortcut this app registered. */
      unregisterAll(): void;
      /** Whether this app holds `accelerator` (any spelling). */
      isRegistered(accelerator: string): boolean;
      /** The canonical accelerators this app holds, in registration
       * order. */
      list(): string[];
      /** The canonical form of an accelerator, or `null` when it doesn't
       * parse. */
      canonicalize(accelerator: string): string | null;
      /** A registered shortcut was pressed. */
      onshortcut:
        | ((
          this: DesktopShortcuts,
          ev: CustomEvent<ShortcutEventDetail>,
        ) => any)
        | null;
      addEventListener(
        type: "shortcut",
        listener: (
          this: DesktopShortcuts,
          ev: CustomEvent<ShortcutEventDetail>,
        ) => any,
        options?: boolean | AddEventListenerOptions,
      ): void;
      addEventListener(
        type: string,
        listener: EventListenerOrEventListenerObject,
        options?: boolean | AddEventListenerOptions,
      ): void;
      removeEventListener(
        type: "shortcut",
        listener: (
          this: DesktopShortcuts,
          ev: CustomEvent<ShortcutEventDetail>,
        ) => any,
        options?: boolean | EventListenerOptions,
      ): void;
      removeEventListener(
        type: string,
        listener: EventListenerOrEventListenerObject,
        options?: boolean | EventListenerOptions,
      ): void;
    }

    /**
     * Global shortcuts: key combinations that reach the app whichever app
     * has the keyboard focus.
     *
     * ```ts
     * await Deno.desktop.shortcuts.register("CommandOrControl+Shift+Space",
     *   () => win.show());
     * ```
     *
     * Accelerators use the menu syntax: modifiers (`CommandOrControl`,
     * `Control`, `Alt`/`Option`, `Shift`, `Super`/`Meta`, and `Command` on
     * macOS) then one key (`A`-`Z`, `0`-`9`, punctuation, `F1`-`F24`,
     * `Space`, `Enter`, `Escape`, arrows, `PageUp`, `Num0`-`Num9`, media
     * keys, ...). Per OS: macOS Carbon hot keys (no Accessibility
     * permission needed), Windows `RegisterHotKey`, X11 key grabs, and on
     * Wayland the XDG GlobalShortcuts portal, where the desktop asks the
     * user to approve each shortcut; without that portal (or on the Winit
     * backend) registration rejects with `Deno.errors.NotSupported`.
     * Shortcuts are released when the app exits.
     *
     * Not available in workers.
     *
     * @category Desktop
     * @experimental
     */
    export const shortcuts: DesktopShortcuts;

    /** Whether the app starts at login: `"requires-approval"` means it is
     * registered but the user has to allow it in the system settings
     * (macOS Login Items, or a Windows startup entry the user turned
     * off). */
    export type LaunchAtLoginState =
      | "enabled"
      | "disabled"
      | "requires-approval"
      | "not-supported";

    /**
     * Start the app when the user logs in: macOS 13+ `SMAppService` (the app
     * bundle becomes a login item), Windows an `HKCU\...\Run` value, Linux
     * an XDG autostart entry (`~/.config/autostart/<app id>.desktop`). The
     * entry is named after the app's identifier. `set` resolves with the
     * state afterwards and rejects with the OS's message when it failed.
     *
     * `set` needs `--allow-sys` (unscoped): it rejects with
     * `Deno.errors.NotCapable` without it. `get` needs no permission.
     *
     * Not available in workers.
     *
     * @category Desktop
     * @experimental
     */
    export const launchAtLogin: {
      get(): Promise<LaunchAtLoginState>;
      set(enabled: boolean): Promise<LaunchAtLoginState>;
    };

    /**
     * The OS's secret store, for a small secret per (service, account), with
     * the CEF and WebView backends: on Linux the Secret Service
     * (gnome-keyring, KWallet's Secret Service, KeePassXC) through libsecret;
     * on macOS the Keychain; on Windows the Credential Manager. `supported`
     * is false elsewhere (Winit), where every call rejects with
     * `Deno.errors.NotSupported`.
     *
     * Linux: items carry the attributes `service` and `account` (as
     * `secret-tool store … service S account A` writes them); `set` replaces
     * what is there. A store that can't answer rejects with an `Error` named
     * `"SecureStoreUnavailable"` whose message says why and what to do: no
     * session bus, no provider ("install gnome-keyring", "enable KWallet's
     * Secret Service"), or a locked keyring whose unlock prompt no one here
     * can answer (refused at once) or no one answered within `timeout` (20 s
     * by default). There is never a plaintext fallback, and a locked item is
     * never `null`.
     *
     * macOS: a generic password (`service` / `account`) that only this app
     * reads without a prompt (code injected into its process aside): in the
     * data-protection keychain when the app is signed with a keychain access
     * group (a provisioning profile), else in the login keychain with an
     * access list naming only the app's host executable, so another program
     * gets macOS's prompt, never the secret. That executable is named by its
     * designated requirement when signed and by its code hash when unsigned
     * or ad-hoc signed, so such builds with byte-identical hosts read each
     * other's items. Another program of the user can write a login-keychain
     * item without a prompt (replace its value, or plant one this app would
     * read): a Developer ID (or otherwise team-) signed app reads such an
     * item as `null` and `set` rejects `"SecureStoreUnavailable"`; an
     * ad-hoc signed build gets macOS's prompt for it, and an unsigned one
     * reads it. An item another tool wrote for the same service and account
     * (`security add-generic-password`) is never read (`null`) and makes
     * `set` reject `"SecureStoreUnavailable"` until it is deleted with the
     * tool that wrote it. `set` and `delete` never prompt (a locked keychain
     * rejects); `get` may (a locked keychain to unlock, an ad-hoc build
     * rebuilt since it stored the item) and rejects after `timeout`.
     *
     * Windows: generic credentials in the user's Credential Manager, kept on
     * this machine and encrypted for the user (DPAPI), under a target that
     * names the app (`laufey/<app id>/<service>/<account>`, percent-encoded).
     * A value may be up to 64 KiB (a long one is split across several
     * credentials); a longer one rejects. A logon session with no credential
     * store (a service, an SSH key logon) rejects with
     * `"SecureStoreUnavailable"` saying so; there is never a plaintext
     * fallback. An item an earlier runtime stored in the PasswordVault
     * (resource = service, user = account) is moved into the Credential
     * Manager the first time it is read.
     *
     * Needs the `secureStore` desktop capability baked in by the app's
     * packaging (`"capabilities": ["secureStore"]` in the embedded
     * `.deno-desktop/app.json`), or `--allow-sys` (unscoped): the store is
     * shared by every app of the user. Without either, `get` / `set` /
     * `delete` reject with `Deno.errors.NotCapable`. `supported` needs
     * neither. The runtime does not tell callers apart: every caller in the
     * app's process reaches the same items. Each call runs off the
     * JavaScript thread.
     *
     * Not available in workers.
     *
     * @category Desktop
     * @experimental
     */
    export const secureStore: {
      readonly supported: boolean;
      /** The secret, or `null` when there is none. */
      get(
        service: string,
        account: string,
        options?: { timeout?: number },
      ): Promise<string | null>;
      /** Store `value` (text), replacing what is there. `label` is what a
       * keyring manager shows (the service by default). */
      set(
        service: string,
        account: string,
        value: string,
        options?: { label?: string; timeout?: number },
      ): Promise<void>;
      /** Delete it; deleting nothing resolves too. */
      delete(
        service: string,
        account: string,
        options?: { timeout?: number },
      ): Promise<void>;
    };

    /**
     * One sample of the machine from {@linkcode systemStats}: aggregate
     * figures only (no per-process data, no host names, no device serials).
     *
     * @category Desktop
     * @experimental
     */
    export interface SystemStats {
      /** Date.now() when sampled. */
      at: number;
      /** Percent busy (0-100, one decimal) across all cores since this
       * sampler's previous stats(); null when unknown. `cores` only with
       * perCore. */
      cpu: { total: number | null; cores?: number[] };
      /** Percent utilization (0-100) of the busiest / aggregate GPU; null
       * when unknown. `devices` when the OS names them. */
      gpu: {
        utilization: number | null;
        devices?: { name: string; utilization: number | null }[];
      };
      /** Memory pressure in percent (0-100); null when unknown. */
      memory: {
        pressure: number | null;
        usedBytes?: number;
        totalBytes?: number;
      };
    }

    /**
     * A sampler from {@linkcode systemStats.createSampler}.
     *
     * @category Desktop
     * @experimental
     */
    export interface SystemStatsSampler {
      /** One sample. The first call on a sampler primes it (two snapshots
       * ~100 ms apart) so it returns a CPU figure. */
      stats(options?: { perCore?: boolean }): Promise<SystemStats>;
      /** Calls cb every intervalMs (>= 1000, else RangeError) with a sample;
       * skips ticks while the app has windows and every one is hidden
       * (resumes when one is shown; an app with no window, such as a
       * tray-only app, keeps sampling). Returns the unsubscribe. */
      onStats(
        cb: (stats: SystemStats) => void,
        options: { intervalMs: number; perCore?: boolean },
      ): () => void;
      /** Stops every subscription and frees the sampler. */
      close(): void;
    }

    /**
     * The machine's CPU, GPU and memory figures, sampled natively inside the
     * runtime: macOS `host_processor_info`, IOKit's `PerformanceStatistics`
     * and `kern.memorystatus_level`; Linux `/proc/stat`, `/proc/meminfo`,
     * amdgpu's `gpu_busy_percent` and NVIDIA's NVML when the driver
     * installed it; Windows `GetSystemTimes`, PDH's GPU engine counters and
     * `GlobalMemoryStatusEx`. A GPU the OS gives no figure for (Intel on
     * Linux, for one) is `null`.
     *
     * Sampling (`stats()`, `onStats` ticks) needs the `systemStats` desktop
     * capability baked in by the app's packaging (`"capabilities":
     * ["systemStats"]` in the embedded `.deno-desktop/app.json`), or
     * `--allow-sys` (unscoped); without either `stats()` rejects and
     * `onStats` throws `Deno.errors.NotCapable`. No other permission: no
     * `--allow-read`, `--allow-run` or `--allow-ffi`. Nothing is sampled
     * unless a `stats()` call or a live `onStats` subscription asks, and
     * each sample runs off the JavaScript thread.
     *
     * Not available in workers.
     *
     * @category Desktop
     * @experimental
     */
    export const systemStats: {
      /** Whether this runtime can sample on this OS (true on macOS, Linux,
       * Windows). */
      readonly supported: boolean;
      /** A sampler: each one keeps its own previous CPU snapshot, so its
       * figure is "since this caller's previous call". */
      createSampler(): SystemStatsSampler;
    };

    /**
     * DevTools control. `enabled` is false when the app was launched with
     * DevTools turned off (`LAUFEY_INSPECTABLE=0`, or `"inspectable": false`
     * in the packaged app's `laufey-launch.json`): then neither these calls
     * nor the user (F12, the context menu, Safari's Develop menu, remote
     * debugging) can open them. The per-window functions are the
     * `BrowserWindow` methods.
     *
     * Not available in workers.
     *
     * @category Desktop
     * @experimental
     */
    export const devtools: {
      readonly enabled: boolean;
      // deno-lint-ignore no-explicit-any
      open(window: BrowserWindow<any>, options?: OpenDevtoolsOptions): void;
      // deno-lint-ignore no-explicit-any
      close(window: BrowserWindow<any>): void;
      toggle(
        // deno-lint-ignore no-explicit-any
        window: BrowserWindow<any>,
        options?: OpenDevtoolsOptions,
      ): void;
      // deno-lint-ignore no-explicit-any
      isOpen(window: BrowserWindow<any>): boolean;
    };

    /** OS-level accessibility preferences reported by
     * {@linkcode getAccessibilitySettings} and
     * {@linkcode onAccessibilityChange}. */
    export interface AccessibilitySettings {
      /** The user prefers reduced motion / animations. */
      readonly reduceMotion: boolean;
      /** High-contrast mode / increased contrast is enabled. */
      readonly highContrast: boolean;
      /** Display colors are inverted. */
      readonly invertedColors: boolean;
      /** The user prefers reduced transparency / translucency. */
      readonly reduceTransparency: boolean;
      /** A screen reader (VoiceOver, NVDA/JAWS/Narrator, Orca) is active. */
      readonly screenReader: boolean;
    }

    export interface DesktopEventMap {
      /** The application became active / foreground (fires even with zero
       * windows open). */
      activate: Event;
      /** The application became inactive / background (fires even with zero
       * windows open). */
      deactivate: Event;
      /** OS-level accessibility settings changed. */
      accessibilitychange: CustomEvent<AccessibilitySettings>;
      /** Displays were added, removed, rearranged or rescaled, or a work
       * area changed; read {@linkcode screens} again. */
      displaychanged: Event;
      /** What {@linkcode platformFeatures} reports may have changed: on
       * Linux a tray host appeared or went away. Read it again; create a
       * refused tray again once `trayHost` is true. */
      platformfeatureschanged: Event;
      /** What {@linkcode titleBarPreferences} reports changed: the user
       * moved the window buttons, or changed the double-click action, the
       * colour scheme or the accent colour. Read it again. */
      titlebarpreferenceschanged: Event;
      /** Cancelable: {@linkcode quit} was called, or the OS asks the app to
       * quit. Its `reason` is `"session-end"` when the user's session is
       * ending (see {@linkcode quit}), else `"quit"`. */
      beforequit: Event & { readonly reason: "quit" | "session-end" };
      /** An application-menu item was clicked. Fires for every click, after
       * the window's own `"menuclick"`, whether or not the window that set
       * the menu is still open: on macOS the menu bar keeps showing the
       * menu of a window that closed, so an app with no window left (one
       * that keeps running, a tray app) hears its menu here. */
      menuclick: CustomEvent<AppMenuClickDetail>;
      /** A URL routed to the running app (macOS). */
      openurl: CustomEvent<OpenUrlDetail>;
      /** A file opened with the running app (macOS). */
      openfile: CustomEvent<OpenFileDetail>;
      /** The app was launched again while running, with
       * `desktop.app.singleInstance` on. */
      secondinstance: CustomEvent<SecondInstanceDetail>;
      /** A click on one of the app's notifications that no live
       * `Notification` owns (see {@linkcode NotificationResponseDetail}). */
      notificationresponse: CustomEvent<NotificationResponseDetail>;
      /** The answer an autofill handler gave was refused as one the event
       * can't take (see {@linkcode setAutofillHandler}). */
      autofillrefused: CustomEvent<AutofillRefusedDetail>;
      /** The answer a FedCM handler gave was refused; the request still
       * waits for another (see {@linkcode setFedcmHandler}). */
      fedcmrefused: CustomEvent<FedcmRefusedDetail>;
      /** A FedCM request ended unanswered (the page aborted or navigated,
       * the view closed): close its account chooser (see
       * {@linkcode setFedcmHandler}). */
      fedcmcancel: CustomEvent<FedcmCancelDetail>;
    }

    /** The links the app was launched with: the arguments of this process
     * that are absolute URLs with a registered scheme or `http` / `https`
     * URLs, plus (macOS) the links delivered before the first `"openurl"`
     * listener was added.
     * Taken on first read; a link delivered after that is an `"openurl"`
     * event instead, so each link is seen once. */
    export const launchUrls: readonly string[];

    /** The files the app was launched with: the arguments of this process
     * that name an existing path (or are `file:` URLs), as absolute paths,
     * plus (macOS) the files delivered before the first `"openfile"`
     * listener was added. Taken on first read, like `launchUrls`. */
    export const launchFiles: readonly string[];

    /** Clicks on the app's notifications that arrived before the first
     * `"notificationresponse"` listener was added: on macOS and Windows the
     * click that launched the app (`launch: true`). Taken on first read, like
     * `launchUrls`. */
    export const launchNotificationResponses:
      readonly NotificationResponseDetail[];

    /** `true` when the app is a browser app (`desktop.app.browser` in
     * deno.json, or `"browser": true` in an embedded
     * `.deno-desktop/app.json`). `http` / `https` links reach every app as
     * deep links do (in {@linkcode launchUrls}, as `"openurl"` events on
     * macOS and in `"secondinstance"` events' `urls`), so this only says how
     * the app was packaged. Opened HTML files arrive like any opened file
     * ({@linkcode launchFiles}, `"openfile"`; on Windows through the
     * `"<exe>" -- "%1"` association). `false` otherwise, and in a worker.
     * The schemes are never registered for the app
     * ({@linkcode registerScheme} refuses them): the OS lists a browser app
     * from its packaging, and only the user makes it the default. */
    export const browserLinks: boolean;

    /** A click on one of the app's notifications that no live
     * `Notification` object owns: one an earlier run of the app posted, a
     * {@linkcode Deno.desktop.notifications.schedule}d one, or the click that
     * launched the app. Delivered as `Deno.desktop`'s
     * `"notificationresponse"` event, or in
     * {@linkcode Deno.desktop.launchNotificationResponses}.
     *
     * The runtime drops a click it didn't post: where the OS delivers clicks
     * through a call any local process can make (Windows' toast activator,
     * Linux's `ActivateAction` on the session bus), each notification's
     * arguments carry a MAC under a key of this install's own, and a click
     * whose MAC doesn't verify, or that is over the size limits, never
     * arrives. That proves only that the notification came from this install
     * of the app: treat `tag`, `action` and especially `data` as untrusted
     * input (the data is whatever the app stored, often from a page or a
     * server), validate it before acting on it. */
    export interface NotificationResponseDetail {
      /** The notification's tag. */
      tag: string;
      /** The clicked action button's `action`, or `null` for the body. */
      action: string | null;
      /** The notification's `data` (parsed back from JSON), if it had any. */
      data: unknown;
      /** It arrived before the app listened: the click that launched it (or
       * one made while it was starting). */
      launch: boolean;
    }

    /** What notifications can do here (`Deno.desktop.notifications`). */
    export interface NotificationCapabilities {
      show: boolean;
      /** `schedule()` delivers at its time, at least while the app runs. */
      schedule: boolean;
      /** The OS delivers a scheduled notification while the app isn't
       * running (macOS, Windows). On Linux the runtime's own timer delivers
       * it while the app runs; the schedule is kept with the app's data and
       * re-armed at the next launch, which delivers one whose time passed
       * meanwhile at once. */
      schedulePersists: boolean;
      /** Action buttons are shown. */
      actions: boolean;
      clicks: boolean;
      /** A click while the app isn't running launches it and arrives in
       * `launchNotificationResponses` (macOS, Windows; not Linux, whose
       * notification servers send clicks to the process that posted). */
      coldStart: boolean;
      /** `getDelivered()` / `removeDelivered()` read and clear the OS
       * notification center's list (macOS, Windows; not Linux, whose
       * notification servers keep no list for apps). */
      delivered: boolean;
    }

    /** Options of {@linkcode Deno.desktop.notifications.schedule}. */
    export interface ScheduledNotificationOptions {
      title: string;
      body?: string;
      /** When to deliver it; a time in the past shows it now. */
      at: Date | number;
      /** Identifies it to `cancel()` and in responses; a random UUID when
       * omitted. A later notification with the same tag replaces it. */
      tag?: string;
      actions?: NotificationAction[];
      /** Stored with the notification as JSON (at most 4 KiB). */
      data?: unknown;
      /** A `data:` URL (PNG). */
      icon?: string;
      silent?: boolean;
      requireInteraction?: boolean;
    }

    /** A scheduled notification not delivered yet. */
    export interface ScheduledNotification {
      tag: string;
      title: string;
      body: string;
      at: Date;
      data: unknown;
      actions: NotificationAction[];
    }

    /** An activity the app is engaged in, for Handoff and Spotlight. */
    export interface UserActivity {
      /** Reverse-DNS; listed in the bundle's `NSUserActivityTypes` for
       * another device (or a Spotlight result) to continue it. */
      type: string;
      title?: string;
      /** An http(s) URL a device without the app opens in a browser. */
      url?: string;
      /** String values; all are required to continue the activity. */
      userInfo?: Record<string, string>;
      keywords?: string[];
      /** Offered to the user's other devices (default `true`). */
      handoff?: boolean;
      /** Indexed by Spotlight (default `false`). */
      searchable?: boolean;
    }

    /** A user activity the user continued. */
    export interface ContinuedUserActivity {
      type: string;
      title: string;
      url: string | null;
      userInfo: Record<string, string>;
    }

    /** Handoff and Spotlight through `NSUserActivity` (macOS). Windows and
     * Linux have none: `set()` and `clear()` return `false` there.
     *
     * @experimental */
    export const userActivity: {
      /** Make `activity` the app's current activity. Returns `false` for an
       * invalid one and where there are none. */
      set(activity: UserActivity): boolean;
      /** End the current activity. */
      clear(): boolean;
      /** Call `listener` for each activity the user continues (Handoff from
       * another device, a Spotlight result); one that launched the app
       * arrives once a listener is added. Returns a function that removes
       * it. */
      onContinue(
        listener: (activity: ContinuedUserActivity) => void,
      ): () => void;
    };

    /** Scheduled notifications and notification capabilities.
     *
     * Mechanisms: macOS `UNUserNotificationCenter` (a calendar or
     * time-interval trigger), Windows toasts (`ScheduledToastNotification`;
     * the app registers its AppUserModelID and a COM activator per user, under
     * `HKCU\Software\Classes`, the first time it posts), Linux
     * `org.freedesktop.Notifications` with the runtime's own timer. */
    export const notifications: {
      capabilities(): NotificationCapabilities;
      /** Schedule a notification; resolves with its tag. Rejects with
       * `Deno.errors.NotSupported` where it can't be scheduled. Its clicks
       * arrive as `"notificationresponse"` events. Needs `--allow-sys`
       * (unscoped), like `new Notification()`: `Deno.errors.NotCapable`
       * without it. */
      schedule(options: ScheduledNotificationOptions): Promise<string>;
      /** The pending scheduled notifications, soonest first. */
      getScheduled(): Promise<ScheduledNotification[]>;
      /** The app's notifications the notification center still shows
       * (macOS, Windows), oldest first. `at` is when each was delivered
       * (macOS), or the epoch where the OS doesn't say (Windows). Empty where
       * `capabilities().delivered` is false. */
      getDelivered(): Promise<ScheduledNotification[]>;
      /** Remove delivered notifications from the notification center: those
       * with the given tags, or all the app's when called without. Scheduled
       * ones are left alone (`cancel()` removes both). */
      removeDelivered(tags?: string | string[]): void;
      /** Cancel the scheduled notification `tag`, and remove a delivered one
       * with that tag from the notification center. */
      cancel(tag: string): void;
      /** `Notification.requestPermission()`, plus `{ provisional: true }`:
       * quiet authorization, which macOS grants without a prompt (the
       * notifications go to the Notification Center without a banner until
       * the user keeps them). Windows and Linux have no prompt: their status
       * is the user's setting / whether a notification server runs. */
      requestPermission(
        options?: { provisional?: boolean },
      ): Promise<"granted" | "denied" | "prompt" | "unsupported">;
    };

    /** What menus can do here. */
    export interface MenuCapabilities {
      appMenu: boolean;
      /** Application-menu accelerators fire their items from the keyboard. */
      accelerators: boolean;
      contextMenu: boolean;
      /** `showContextMenu()` resolves when the menu closes. */
      contextClosed: boolean;
      /** Item icons are drawn. */
      icons: boolean;
      /** Item tooltips are shown. */
      tooltips: boolean;
      /** Destructive items are drawn as such (red). */
      destructive: boolean;
      /** {@linkcode BrowserWindow.getApplicationMenu},
       * {@linkcode getApplicationMenu} and {@linkcode Dock.getMenu} read
       * the native menu back. */
      snapshot: boolean;
      /** {@linkcode Dock.setMenu} shows the menu (macOS, Windows). */
      dockMenu: boolean;
      /** The dock menu is a Windows jump list (see {@linkcode Dock.setMenu}). */
      jumpList: boolean;
    }

    /** The menu capabilities of this backend and OS. */
    export function menuCapabilities(): MenuCapabilities;

    /** Who handles a deep-link scheme, from this app's point of view:
     *
     * - `"self"`: this app (this executable or bundle).
     * - `"other"`: another app. A link with the scheme, including an OAuth
     *   callback, goes to that app, not this one.
     * - `"none"`: no app; opening a link with the scheme fails.
     */
    export type SchemeOwner = "self" | "other" | "none";

    /** The result of {@linkcode Deno.desktop.getSchemeOwner}. */
    export interface SchemeOwnerInfo {
      owner: SchemeOwner;
      /** What identifies the current handler, for display only: an
       * executable path (Windows), a bundle id (macOS) or a `.desktop` file
       * id (Linux). It comes from the OS's handler database, which any
       * program of the same user can write: don't act on it. */
      handler?: string;
    }

    /** The result of {@linkcode Deno.desktop.registerScheme}. */
    export interface RegisterSchemeResult {
      /** Whether this app handles the scheme after the call. */
      registered: boolean;
      /** The handler after the call. */
      owner: SchemeOwner;
      /** As in {@linkcode SchemeOwnerInfo.handler}. */
      handler?: string;
      /** Why the app does not handle the scheme, when it doesn't (another
       * app handles it, a Windows "UserChoice" overrides the registration,
       * `xdg-mime` is not installed, the app is not running from a bundle,
       * …). */
      reason?: string;
    }

    /** Options of {@linkcode Deno.desktop.registerScheme}. */
    export interface RegisterSchemeOptions {
      /** Take the scheme over from another app. Only `true` forces.
       *
       * **Only on an explicit user action** (e.g. "Make this app the handler
       * for `acme:` links" in the app's settings): the other app loses the
       * scheme. On macOS this changes the system's default handler for the
       * scheme, which the OS may confirm with the user. A Windows
       * "UserChoice" (the user picked a handler in Settings) cannot be
       * overridden by any app; the result then reports `registered: false`.
       *
       * Forcing needs `--allow-sys` (unscoped): the call rejects with
       * `Deno.errors.NotCapable` without it.
       */
      force?: boolean;
    }

    /** Who handles one of the app's deep-link schemes (declared in
     * `desktop.app.deepLinks`), so the app can tell whether a link with the
     * scheme will reach it. Rejects with a `TypeError` for any other scheme.
     *
     * Check it before starting a sign-in whose callback uses the scheme: if
     * another app handles it (`"other"`), the OS would hand that app the
     * callback (RFC 8252 §8.6), so use a loopback redirect instead, or ask
     * the user whether to make this app the handler
     * ({@linkcode Deno.desktop.registerScheme} with `force`).
     *
     * The answer is a snapshot. Any program running as the same user can
     * register itself for the scheme at any time and the OS offers no
     * protection against that, so `"self"` is not proof that a callback
     * reaches this app: keep PKCE (and `state`) on every flow.
     *
     * - Windows: the `UserChoice` for the scheme if the user made one, else
     *   `HKCU\Software\Classes\<scheme>`, else
     *   `HKLM\Software\Classes\<scheme>`; this app's is the one whose
     *   command runs this executable.
     * - macOS: the LaunchServices default handler, by bundle id.
     * - Linux: the `x-scheme-handler/<scheme>` default of the freedesktop
     *   `mimeapps.list` files, then `mimeinfo.cache`; this app's is its own
     *   `<app id>.desktop` entry, or one that runs this executable.
     */
    export function getSchemeOwner(scheme: string): Promise<SchemeOwnerInfo>;

    /** Register this app as the handler of one of its deep-link schemes
     * (declared in `desktop.app.deepLinks`); rejects with a `TypeError` for
     * any other scheme.
     *
     * The runtime already does this at startup, in the background, for every
     * declared scheme that no app handles, and refreshes this app's own
     * registration when it is out of date (e.g. the app moved). It never
     * takes a scheme another app handles. Call this to retry, or, with
     * `force`, to take the scheme over from another app on an explicit user
     * action.
     *
     * Without `force` the app is registered only when no app handles the
     * scheme or this app already does; otherwise the result is
     * `registered: false` with the other app as the owner. The result always
     * reports the handler the OS sees after the call.
     *
     * - Windows: writes `HKCU\Software\Classes\<scheme>` (`URL Protocol`,
     *   `DefaultIcon`, `shell\open\command` = `"<this exe>" -- "%1"`: the
     *   `--` makes everything after it a positional argument, so a link can
     *   never add options). A per-user registration shadows a machine-wide
     *   one; an older registration without the `--` is rewritten.
     * - macOS: registers the app bundle with LaunchServices; with `force`,
     *   also makes it the scheme's default handler. Requires running from
     *   the app bundle.
     * - Linux: installs `~/.local/share/applications/<app id>.desktop`
     *   (hidden from menus) and runs `xdg-mime default` for the scheme;
     *   `registered` is `false` with a `reason` when `xdg-mime` is missing.
     *   Needs the app id (`desktop.app.identifier`, or the one the packager
     *   derived into the launch configuration), which names the entry.
     *
     * Not available in a development run (`deno desktop --hmr`, a dev
     * server): the result is `registered: false`. The executable path
     * registered is always the running app's own, never from input.
     *
     * Registering needs no privileges beyond the user's own: every write is
     * per-user (Windows `HKCU`, the user's LaunchServices database, the
     * user's XDG directories).
     */
    export function registerScheme(
      scheme: string,
      options?: RegisterSchemeOptions,
    ): Promise<RegisterSchemeResult>;

    /** What {@linkcode Deno.desktop.passkeys.capabilities} reports. */
    export interface PasskeyCapabilities {
      /** Touch ID / iCloud Keychain (macOS), Windows Hello (Windows). */
      platformAuthenticator: boolean;
      /** Roaming security keys (USB / NFC / BLE; USB only on Linux). */
      securityKeys: boolean;
    }

    /** Options of {@linkcode Deno.desktop.passkeys.create} / `get`. */
    export interface PasskeyRequestOptions {
      /** The window the OS sheet / dialog is anchored to. Defaults to the
       * focused window (on macOS the key, main or first visible window; on
       * Windows the foreground window when it is the app's, else its first
       * visible window). With no visible window (e.g. before the initial
       * window has loaded) the request resolves with `unknown`, "no window to
       * anchor the passkey request to". */
      // deno-lint-ignore no-explicit-any
      window?: BrowserWindow<any> | number;
    }

    /**
     * Native passkeys: WebAuthn ceremonies through the OS platform
     * authenticator, for an app whose page origin (a custom scheme, a
     * loopback address) can't satisfy the RP ID the browser engine checks.
     *
     * Strings in, strings out, in the wire format of
     * `@clerk/electron-passkeys`, so a preload can expose this unchanged to
     * `@clerk/electron/passkeys`: `optionsJson` is
     * `PublicKeyCredentialCreationOptions` / `RequestOptions` as JSON with
     * unpadded base64url binary members, and every request resolves with a
     * JSON envelope, `{"ok":true,"credential":{...}}` or
     * `{"ok":false,"error":{"code","message"}}`, `code` one of `cancelled`,
     * `invalid_rp`, `not_supported`, `timeout`, `unknown`. It rejects only
     * on a wrong argument type.
     *
     * **Security.** Treat `optionsJson` as untrusted input and the result as
     * a credential for the RP: call this only from the app's own trusted
     * code, never on behalf of arbitrary web content. This path skips the
     * browser's origin check; on Windows nothing ties the RP ID to the app,
     * so check it against the RP IDs the app expects.
     *
     * One ceremony runs at a time; a request made meanwhile resolves with
     * `unknown` ("a passkey request is already in progress").
     *
     * **Per OS.**
     * - macOS 12+: the app's code signature must carry
     *   `com.apple.developer.associated-domains` = `webcredentials:<rp-id>`
     *   (with a provisioning profile), and
     *   `https://<rp-id>/.well-known/apple-app-site-association` must list
     *   `<TeamID>.<bundle-id>`; otherwise every request is `invalid_rp`.
     *   The OS builds clientDataJSON (origin `https://<rp-id>`).
     * - Windows 10 1903+: `webauthn.dll`; any RP ID; clientDataJSON is built
     *   with origin `https://<rp-id>`. A request without `timeout` ends
     *   after 60 s.
     * - Linux: no platform authenticator; USB security keys (FIDO2 / U2F)
     *   through libwebauthn in `liblaufey_webauthn.so` beside the backend
     *   host, which builds clientDataJSON with origin `https://<rp-id>`.
     *   `capabilities()` reports `securityKeys` when the library is there and
     *   can list HID devices; otherwise requests resolve with
     *   `not_supported` (`platformFeatures().passkeysReason` says why). A
     *   registration that asks for a `"platform"` attachment is
     *   `not_supported`.
     *
     * Not available in workers.
     *
     * @category Desktop
     * @experimental
     */
    export const passkeys: {
      /** What a request can use right now. */
      capabilities(): Promise<PasskeyCapabilities>;
      /** A registration ceremony (`navigator.credentials.create`). */
      create(
        optionsJson: string,
        options?: PasskeyRequestOptions,
      ): Promise<string>;
      /** An authentication ceremony (`navigator.credentials.get`). */
      get(
        optionsJson: string,
        options?: PasskeyRequestOptions,
      ): Promise<string>;
    };

    /** A WebAuthn ceremony a page started (`navigator.credentials.create()`
     * or `.get()`) in one of the app's {@linkcode WebView}s or windows'
     * own pages, as the backend hands it to the provider
     * {@linkcode Deno.desktop.setWebAuthnProvider} installed: the
     * backend's request document (its members as it names them, binary
     * values unpadded base64url) plus {@linkcode signal}. The backend has
     * already made the browser's checks (a secure context, the RP ID
     * against the document's origin and the Public Suffix List, strict
     * options, the timeout); nothing failing them reaches the provider.
     *
     * **Security.** `origin`, `topOrigin`, `rpId`, `clientDataJSON` and
     * `clientDataHash` are the engine's facts, never the page's: trust
     * them, and only them. `options.extensions` and `options.hints` are
     * the page's own: untrusted input. Never log the document (it carries
     * the challenge and the client data).
     *
     * @category Desktop
     * @experimental
     */
    export interface WebAuthnProviderRequest {
      /** The ceremony's id (the backend's). */
      id: number;
      /** `"create"` (a registration) or `"get"` (an authentication). */
      kind: "create" | "get";
      /** The requesting document's origin, as the engine knows it. An
       * opaque (sandboxed) document is refused before this. */
      origin: string;
      /** The top-level document's origin. */
      topOrigin: string;
      /** Every ancestor is same-origin (always `true`: a backend that can't
       * tell refuses sub-frames). */
      sameOriginWithAncestors: boolean;
      /** The relying party id the backend decided (the page's, or the
       * origin's host) and checked. */
      rpId: string;
      /** The exact `clientDataJSON` the backend built, unpadded base64url:
       * the page gets these bytes whatever the credential says. */
      clientDataJSON: string;
      /** SHA-256 of `clientDataJSON`, unpadded base64url: the provider
       * signs over `authenticatorData || clientDataHash`. */
      clientDataHash: string;
      /** The page's mediation (`"optional"` when it gave none). A
       * `"conditional"` request arrives only with
       * {@linkcode WebAuthnProviderOptions.conditional}. */
      mediation: "optional" | "conditional" | "required" | "silent";
      /** The clamped timeout in milliseconds (`0` for a conditional
       * request, which waits for the provider, an abort or a navigation). */
      timeout: number;
      /** The window whose page, or whose view, asked. */
      windowId: number;
      /** The {@linkcode WebView}'s id; `0` for a window's own page. */
      webviewId: number;
      /** `PublicKeyCredentialCreationOptionsJSON` (`create`: `rp`, `user`,
       * `challenge`, `pubKeyCredParams`, `timeout`, `excludeCredentials`,
       * `authenticatorSelection`, `attestation`, …) or
       * `PublicKeyCredentialRequestOptionsJSON` (`get`: `challenge`,
       * `rpId`, `allowCredentials`, `userVerification`, …) with the
       * backend's defaults filled in; binary members unpadded base64url. */
      options: Record<string, unknown>;
      /** Aborted when the ceremony ends unanswered: the page aborted or
       * navigated, the view closed, the timeout passed, or the provider
       * was replaced or removed. An answer after that is dropped. */
      signal: AbortSignal;
    }

    /** A credential the provider made: WebAuthn's
     * `RegistrationResponseJSON` (`create`) or `AuthenticationResponseJSON`
     * (`get`), binary members unpadded base64url. The backend checks it
     * (`id` equal to `rawId`; `response.authenticatorData` with the RP ID
     * hash and user presence, plus attested credential data for `create`;
     * `attestationObject` and `publicKeyAlgorithm` for `create`;
     * `signature` and a `userHandle` of at most 64 bytes for `get`; a
     * `clientDataJSON` that is the backend's own, if given at all) and
     * refuses one that fails as `NotAllowedError`.
     *
     * @category Desktop
     * @experimental
     */
    export interface WebAuthnProviderCredential {
      /** `rawId`'s base64url. */
      id: string;
      rawId: string;
      type: "public-key";
      authenticatorAttachment?: "platform" | "cross-platform";
      response: {
        authenticatorData: string;
        /** `create`. */
        attestationObject?: string;
        /** `create`: the COSE algorithm (`-7` for ES256). */
        publicKeyAlgorithm?: number;
        /** `create`. */
        publicKey?: string;
        /** `create`. */
        transports?: string[];
        /** `get`. */
        signature?: string;
        /** `get`: at most 64 bytes. */
        userHandle?: string;
        /** `clientDataJSON`, when given, must be the request's. */
        [member: string]: unknown;
      };
      clientExtensionResults: Record<string, unknown>;
      [member: string]: unknown;
    }

    /** What the provider answers a {@linkcode WebAuthnProviderRequest}
     * with: a credential, a WebAuthn error for the page (`name` one of
     * `NotAllowedError`, `InvalidStateError`, `NotSupportedError`,
     * `SecurityError`, `AbortError`, `ConstraintError`; any other name
     * reaches the page as `NotAllowedError`), or `fallthrough`, which
     * hands the ceremony to the backend's own authenticators (security
     * keys on WebKitGTK, the OS passkey sheet on WKWebView, `webauthn.dll`
     * on WebView2; see {@linkcode WebViewCapabilities.webauthn}) as if no
     * provider were installed.
     *
     * @category Desktop
     * @experimental
     */
    export type WebAuthnProviderResponse =
      | { type: "credential"; credential: WebAuthnProviderCredential }
      | { type: "error"; name: string; message?: string }
      | { type: "fallthrough" };

    /** The provider's handler: it returns, or resolves with, one answer.
     * A throw, a rejection or a value of another shape answers the page
     * `NotAllowedError`.
     *
     * @category Desktop
     * @experimental
     */
    export type WebAuthnProviderHandler = (
      request: WebAuthnProviderRequest,
    ) => WebAuthnProviderResponse | PromiseLike<WebAuthnProviderResponse>;

    /** What the provider is, as a page sees it through
     * `PublicKeyCredential`'s static methods.
     *
     * @category Desktop
     * @experimental
     */
    export interface WebAuthnProviderOptions {
      /** A user-verifying platform authenticator: the page's
       * `isUserVerifyingPlatformAuthenticatorAvailable()` resolves true.
       * Set it from {@linkcode Deno.desktop.authenticator}'s
       * `capabilities()`. Default `false`. */
      platform?: boolean;
      /** Answers `mediation: "conditional"` requests
       * (`isConditionalMediationAvailable()` resolves true; without it a
       * conditional `get` is `NotSupportedError` to the page). Default
       * `false`. */
      conditional?: boolean;
    }

    /**
     * Becomes the WebAuthn provider of the app's {@linkcode WebView}s and
     * windows' own pages (or, with `null`, stops being it): every
     * `navigator.credentials.create()` / `.get()` a page starts, for any
     * relying party, reaches `handler` after the backend's browser checks,
     * and the handler's answer goes back to the page once. Pages loaded
     * after the call see the provider. Without one, or on `fallthrough`,
     * ceremonies go to the backend's own authenticators
     * ({@linkcode WebViewCapabilities.webauthn}).
     *
     * One answer per ceremony: the first to settle. A handler that throws,
     * rejects or returns a value of another shape answers
     * `NotAllowedError`; so does a ceremony still pending when the handler
     * is replaced or removed (its request's `signal` aborts). A ceremony
     * the page ends first (an `AbortSignal`, a navigation, the view
     * closing, the timeout) aborts the request's `signal`, and a late
     * answer is dropped.
     *
     * To be a real authenticator behind it (the `UV` flag, a key that never
     * leaves the machine) use {@linkcode Deno.desktop.authenticator}.
     *
     * Returns `true` where the backend has the hook
     * ({@linkcode WebViewCapabilities.webauthnProvider}: WebKitGTK,
     * WKWebView on macOS 11+, WebView2), `false` elsewhere (CEF, outside a
     * desktop app), where the handler is kept but never called. Throws a
     * `TypeError` for a handler that is neither a function nor `null`, or
     * a flag that isn't a boolean.
     *
     * ```ts
     * Deno.desktop.setWebAuthnProvider(async (request) => {
     *   if (request.kind !== "get") return { type: "fallthrough" };
     *   const credential = await myStore.assert(request); // signs over
     *   // authenticatorData || base64url-decode(request.clientDataHash)
     *   return credential
     *     ? { type: "credential", credential }
     *     : { type: "error", name: "NotAllowedError" };
     * }, { platform: true });
     * ```
     *
     * Not available in workers.
     *
     * @category Desktop
     * @experimental
     */
    export function setWebAuthnProvider(
      handler: WebAuthnProviderHandler | null,
      options?: WebAuthnProviderOptions,
    ): boolean;

    /** What {@linkcode Deno.desktop.authenticator}'s `capabilities()`
     * resolves with.
     *
     * @category Desktop
     * @experimental
     */
    export interface AuthenticatorCapabilities {
      /** `verifyUser()` can ask the user now (macOS: LocalAuthentication
       * can evaluate device-owner authentication; Windows: Windows Hello
       * is set up; Linux: polkit's authority is on the system bus). */
      userVerification: boolean;
      /** The key calls work (Linux: `liblaufey_webauthn.so` has the P-256
       * calls). */
      keys: boolean;
      /** `keys.create()` makes Secure Enclave keys (macOS, the app signed
       * with a keychain access group). */
      secureEnclave: boolean;
      /** `keys.create()` makes TPM keys (Windows, the Platform Crypto
       * Provider with P-256). */
      tpm: boolean;
      /** `requireUserVerification` is enforced by the OS on the key itself
       * (macOS data-protection keychain: an access control the key can't
       * be used without, `userVerification: "os"`); elsewhere the backend
       * verifies the user before each signature (`"app"`: a promise of the
       * backend, not of the hardware). */
      boundUserVerification: boolean;
      /** Why user verification or hardware keys are missing; absent when
       * nothing is. */
      reason?: string;
    }

    /** How `verifyUser()` ended: the OS verified the user; the prompt was
     * dismissed or timed out; nothing here can verify (no Windows Hello,
     * no polkit agent, no `polkitAction` on Linux); or not verified (a
     * wrong password, too many attempts, bad arguments).
     *
     * @category Desktop
     * @experimental
     */
    export type UserVerificationResult =
      | "verified"
      | "cancelled"
      | "unavailable"
      | "failed";

    /** What `verifyUser()` resolves with: how it ended and, when the user
     * wasn't verified, why, if the OS or laufey said (no Windows Hello set
     * up, no polkit agent, the polkit action not installed, ...).
     *
     * @category Desktop
     * @experimental
     */
    export interface UserVerification {
      result: UserVerificationResult;
      reason?: string;
    }

    /** Options of {@linkcode Deno.desktop.authenticator}'s
     * `verifyUser()`.
     *
     * @category Desktop
     * @experimental
     */
    export interface VerifyUserOptions {
      /** Shown in the OS's prompt (non-empty): macOS LocalAuthentication's
       * reason, Windows Hello's message, on Linux the polkit action's
       * message through `$(laufey.reason)`. */
      prompt: string;
      /** Linux: the polkit action the app installs (`auth_self` for the
       * active session; see laufey's docs/webviews.md for the policy
       * file). Ignored elsewhere; on Linux without it the result is
       * `"unavailable"`. */
      polkitAction?: string;
      /** Gives up with `"cancelled"` after this many milliseconds,
       * dismissing the prompt where the OS can. `0` or absent: 120 s; at
       * most 600 s. */
      timeoutMs?: number;
      /** The window that owns the prompt where the OS has one (Windows
       * Hello's dialog); `0` or absent: the app's foreground or first
       * visible window. macOS's panel belongs to no window. */
      windowId?: number;
    }

    /** A key of {@linkcode Deno.desktop.authenticator}'s `keys`, as the
     * backend documents it (binary members unpadded base64url).
     *
     * @category Desktop
     * @experimental
     */
    export interface AuthenticatorKey {
      tag: string;
      /** Where the private key lives: a Secure Enclave or TPM key never
       * leaves the hardware; a software key (the Keychain, the Windows
       * Software Key Storage Provider, on Linux the scalar sealed in the
       * Secret Service) is kept from other apps, not from the app that
       * made it. */
      protection: "secure-enclave" | "tpm" | "software";
      /** `"none"`; `"os"`: the OS refuses the key until the user is
       * verified; `"app"`: the backend verifies the user before each
       * signature. */
      userVerification: "none" | "os" | "app";
      /** The COSE algorithm: `-7` (ES256). */
      algorithm: number;
      /** The SEC1 uncompressed point (65 bytes), base64url. */
      publicKey: string;
      /** The same key as a `COSE_Key` (`{1: 2, 3: -7, -1: 1, -2: x, -3:
       * y}`, CTAP2's canonical order), base64url: what goes in the attested
       * credential data of a registration's `authenticatorData`. */
      cosePublicKey: string;
    }

    /** Options of `keys.create()`.
     *
     * @category Desktop
     * @experimental
     */
    export interface AuthenticatorKeyCreateOptions {
      /** Every signature needs the user verified (see
       * {@linkcode AuthenticatorCapabilities.boundUserVerification} for who
       * enforces it). */
      requireUserVerification?: boolean;
      /** Secure Enclave or TPM only: `Deno.errors.NotSupported` instead of
       * a software key. */
      hardwareOnly?: boolean;
    }

    /** Options of `keys.sign()`.
     *
     * @category Desktop
     * @experimental
     */
    export interface AuthenticatorKeySignOptions {
      /** `"der"` (default): an X9.62 `Ecdsa-Sig-Value`, what a WebAuthn
       * ES256 `signature` is. `"raw"`: `r || s`, 64 bytes (JOSE,
       * WebCrypto). */
      format?: "der" | "raw";
      /** The verification prompt, for a key that needs the user verified
       * (absent: the backend's own text). */
      prompt?: string;
      /** Linux: the polkit action for that verification. */
      polkitAction?: string;
      /** The verification's timeout in milliseconds (`0` or absent:
       * 120 s). */
      timeoutMs?: number;
      /** The window that owns the verification prompt where the OS has one
       * (`0` or absent: the app's foreground or first visible window). */
      windowId?: number;
    }

    /**
     * The platform authenticator: what an app needs to be a real
     * authenticator behind its {@linkcode Deno.desktop.setWebAuthnProvider}
     * (or any other signer): the OS verifying the user (the `UV` flag it
     * sets in `authenticatorData`) and ECDSA P-256 keys the private half
     * of which never leaves the machine. The WebView backend on macOS
     * (LocalAuthentication; the Secure Enclave, else Keychain software
     * keys), Windows (Windows Hello; NCrypt: the TPM, else the Software Key
     * Storage Provider) and Linux (polkit; software keys sealed in the
     * Secret Service). On CEF, and outside a desktop app, `capabilities()`
     * reports everything `false` with a `reason`, `verifyUser()` resolves
     * `{ result: "unavailable", reason }` and every key call rejects with
     * `Deno.errors.NotSupported`.
     *
     * Keys are named by a `tag` the app picks (1 to 128 of `A-Z a-z 0-9 .
     * _ -`; any other value is a `TypeError`); the app id keeps apps
     * apart. A key is never replaced: `create()` of a taken tag rejects
     * with `Deno.errors.AlreadyExists`; `get()`, `sign()` and `delete()`
     * of a missing one with `Deno.errors.NotFound`; a facility that can't
     * answer (no Secure Enclave for `hardwareOnly`, no Secret Service, a
     * locked keyring) with `Deno.errors.NotSupported` saying why; a
     * signature whose user verification the user dismissed with an
     * `AbortError` `DOMException`; a failed OS call with an `Error`.
     *
     * `sign()` is ECDSA over SHA-256 of `data` (1 to 65536 bytes; for a
     * WebAuthn assertion `authenticatorData || clientDataHash`, the hash
     * being the request's `clientDataHash`, decoded). Each call runs off
     * the JavaScript thread and may block on the OS (Linux: the Secret
     * Service, about 20 s at most) and, for a key that needs the user
     * verified, on the user. `capabilities()` asks the OS and may take a
     * few seconds: call it once at start-up and set the provider's
     * `platform` flag from it.
     *
     * Software keys are kept from other apps, not from code in the app's
     * own process; `"app"` user verification is the backend's promise, not
     * the hardware's. On macOS a rebuilt unsigned or ad-hoc signed app is
     * another app to the login keychain's access list.
     *
     * Not available in workers.
     *
     * @category Desktop
     * @experimental
     */
    export const authenticator: {
      /** What exists here, and why something is missing. */
      capabilities(): Promise<AuthenticatorCapabilities>;
      /** Asks the OS to verify the user: Touch ID, a paired watch or the
       * account password (macOS LocalAuthentication's device-owner
       * authentication), Windows Hello, or polkit's agent on Linux. */
      verifyUser(options: VerifyUserOptions): Promise<UserVerification>;
      readonly keys: {
        /** Makes the key `tag`: Secure Enclave or TPM when present, else
         * software (reported as such), unless `hardwareOnly`. */
        create(
          tag: string,
          options?: AuthenticatorKeyCreateOptions,
        ): Promise<AuthenticatorKey>;
        /** Signs `data` with the key `tag`. */
        sign(
          tag: string,
          data: Uint8Array,
          options?: AuthenticatorKeySignOptions,
        ): Promise<Uint8Array>;
        /** The key's document. */
        get(tag: string): Promise<AuthenticatorKey>;
        /** Deletes the key for good. */
        delete(tag: string): Promise<void>;
        /** The app's keys whose tag starts with `prefix` (absent or `""`:
         * all), sorted by tag. */
        list(prefix?: string): Promise<AuthenticatorKey[]>;
      };
    };

    /** What {@linkcode Deno.desktop.authSession.capabilities} reports. */
    export interface AuthSessionCapabilities {
      /** An OS auth session exists: macOS 10.15+ (`ASWebAuthenticationSession`).
       * `false` on Windows and Linux. */
      supported: boolean;
      /** `ephemeral: true` is honored (macOS). */
      ephemeral: boolean;
      /** `callbackUrl` (an https callback) works: macOS 14.4+. */
      httpsCallback: boolean;
    }

    /** Options of {@linkcode Deno.desktop.authSession.start}. Exactly one of
     * `callbackScheme` and `callbackUrl`. */
    export interface AuthSessionStartOptions {
      /** The sign-in page (http or https; percent-encode anything outside
       * printable ASCII), e.g. the provider's authorization URL with its
       * PKCE challenge and `state`. */
      url: string;
      /** The custom scheme the sign-in ends at (`"myapp"`, no `:`): the
       * first navigation to `myapp:…` completes the session. Not `http`,
       * `https`, `file`, `about`, `data`, `javascript`, `blob`, `ws`, `wss`. */
      callbackScheme?: string;
      /** An https callback (`"https://example.com/auth/done"`, no port,
       * query or fragment): a navigation to that host and path completes the
       * session. macOS 14.4+, and the app needs the host as an associated
       * domain. */
      callbackUrl?: string;
      /** A private browser session: no cookies shared with the browser, and
       * no "“App” Wants to Use “example.com” to Sign In" prompt. Default
       * `false`. */
      ephemeral?: boolean;
      /** The window the sheet is anchored to. Defaults to the key window (or
       * the app's first visible window); with no window the OS shows the
       * sheet on a window of its own. */
      // deno-lint-ignore no-explicit-any
      window?: BrowserWindow<any> | number;
    }

    /** The `code` of an {@linkcode AuthSessionError}. */
    export type AuthSessionErrorCode =
      | "cancelled"
      | "not_supported"
      | "invalid"
      | "busy"
      | "failed";

    /** How {@linkcode Deno.desktop.authSession.start} rejects. */
    export interface AuthSessionError extends Error {
      name: "AuthSessionError";
      /**
       * - `cancelled`: the user closed the sheet or declined the prompt, the
       *   anchor window closed, or the app is quitting.
       * - `not_supported`: no OS auth session (Windows, Linux), or an https
       *   callback before macOS 14.4.
       * - `invalid`: a bad `url`, callback or window.
       * - `busy`: another session is in progress (one at a time per app).
       * - `failed`: the OS refused or failed (`message` says why).
       */
      code: AuthSessionErrorCode;
    }

    /**
     * OS auth sessions: a sign-in in the user's browser that ends at a
     * callback URL (RFC 8252, "OAuth 2.0 for Native Apps").
     *
     * - **macOS** (10.15+): `ASWebAuthenticationSession`, a sheet on the
     *   app's window backed by Safari (or the default browser when it
     *   supports it). Closing the sheet, or `cancel()`, rejects with
     *   `cancelled`.
     * - **Windows, Linux**: the OS has no equivalent; `capabilities()`
     *   reports none and `start()` rejects with `not_supported`. RFC 8252
     *   says to open the system browser and receive the redirect through a
     *   loopback listener or a claimed URL scheme (see
     *   {@linkcode Deno.desktop.registerScheme} and the `openurl` event);
     *   the browser gives no signal when its tab is closed, so keep a
     *   timeout and an in-app cancel button there.
     *
     * `start()` resolves with the full callback URL. Checking `state` and
     * redeeming the code with PKCE are the caller's job. Nothing is logged.
     *
     * ```ts
     * const caps = await Deno.desktop.authSession.capabilities();
     * if (caps.supported) {
     *   const { url } = await Deno.desktop.authSession.start({
     *     url: authorizeUrl,
     *     callbackScheme: "myapp",
     *     ephemeral: true,
     *   });
     *   const code = new URL(url).searchParams.get("code");
     * }
     * ```
     *
     * Not available in workers.
     *
     * @category Desktop
     * @experimental
     */
    export const authSession: {
      /** What this platform supports. */
      capabilities(): AuthSessionCapabilities;
      /** Run a sign-in; resolves with the callback URL, rejects with an
       * {@linkcode AuthSessionError}. */
      start(options: AuthSessionStartOptions): Promise<{ url: string }>;
      /** End the running session because the app gave up on it (the page
       * cancelled, a timeout): its sheet closes and its `start()` rejects
       * with an {@linkcode AuthSessionError} of code `cancelled`, exactly
       * once; the next session can start. Returns `false`, and does
       * nothing, when no session is running, which is always the case on
       * Windows and Linux. */
      cancel(): boolean;
    };

    /**
     * Call a native function on the app's UI thread (the thread AppKit,
     * Win32 windows and GTK objects belong to: the process main thread with
     * the WebView backends, CEF's UI thread), and resolve with its return
     * value.
     *
     * `fn` is a C function `void* fn(void* context)`: a
     * `Deno.UnsafeFnPointer` or a pointer value
     * (e.g. from `Deno.dlopen(...).symbols` through
     * `Deno.UnsafePointer.of`, or an extension's own function). It is called
     * with `context` (default `null`); its pointer-sized return value is
     * resolved as an unsigned bigint (meaningless for a `void` function).
     * The call is queued behind the UI work already posted and never runs
     * on the calling thread.
     *
     * **Full trust**: this is FFI, so it needs `--allow-ffi`, and a wrong
     * pointer or signature crashes the app. A `Deno.UnsafeCallback` is
     * refused with a `TypeError`: it runs JavaScript, so the UI thread would
     * wait for the JavaScript thread, and the app deadlocks as soon as the
     * JavaScript thread waits for the UI thread (most window calls do). The
     * same holds for the raw pointer of an `UnsafeCallback`, which can't be
     * told apart: don't pass one.
     *
     * Rejects without calling `fn` once the app is quitting (the UI thread's
     * event loop has ended), so a call never hangs.
     *
     * Not available in workers.
     *
     * @category Desktop
     * @experimental
     */
    export function runOnMainThread(
      // deno-lint-ignore no-explicit-any
      fn: UnsafeFnPointer<any> | PointerObject,
      context?: PointerValue,
    ): Promise<bigint>;

    /** Why a {@linkcode Deno.desktop.updater} step refused. */
    export type AppUpdateErrorCode =
      | "not_configured"
      | "invalid_manifest"
      | "signature"
      | "wrong_app"
      | "downgrade"
      | "rejected"
      | "no_platform"
      | "expired"
      | "replayed"
      | "insecure_url"
      | "size_exceeded"
      | "integrity"
      | "unsafe_archive"
      | "bundle_mismatch"
      | "version_mismatch"
      | "os_signature"
      | "install_not_writable"
      | "unsupported_layout"
      | "not_staged"
      | "busy"
      | "io";

    /** What every {@linkcode Deno.desktop.updater} step throws (or rejects
     * with) when it refuses: `code` says why. The constructor is
     * `Deno.desktop.updater.AppUpdateError`, for `instanceof` checks.
     *
     * @category Desktop
     * @experimental
     */
    export interface AppUpdateError extends Error {
      readonly name: "AppUpdateError";
      readonly code: AppUpdateErrorCode;
    }

    /** Options for fetching the manifest or the archive. */
    export interface AppUpdateFetchOptions {
      /** Extra trusted CA certificates (PEM), e.g. a test server's. */
      caCerts?: string[];
      /** DEV ONLY: accept `http://` to a loopback host. */
      allowInsecureLoopback?: boolean;
      /** Manifest request timeout (`check()` only). Default 30 000 ms. */
      timeoutMs?: number;
    }

    /** What {@linkcode Deno.desktop.updater.check} found. */
    export interface AppUpdateCheck {
      /** A newer, verified version for this platform. */
      available: boolean;
      /** The manifest's version. */
      version: string;
      /** The running version. */
      currentVersion: string;
      /** The running version is below the manifest's `minVersion`. */
      required: boolean;
      releaseNotes: string | null;
      publishedAt: string | null;
      /** The archive size in bytes. */
      size: number | null;
      /** This build's platform key, `<target>-<backend>`. */
      platform: string | null;
      /** The manifest's `sequence` (`null` when no update is available). */
      sequence: number | null;
      /** The manifest's `expiresAt`, RFC 3339 (`null` when no update is
       * available). */
      expiresAt: string | null;
    }

    /** {@linkcode Deno.desktop.updater.status}. */
    export interface AppUpdateStatus {
      /** Whether updates can run (a key, identifier and version are baked in
       * and the install is replaceable); `reason` says why not. */
      configured: boolean;
      reason: string | null;
      version: string | null;
      appId: string | null;
      platform: string | null;
      install: string | null;
      kind: "macBundle" | "appDir" | "appImage" | null;
      phase: "idle" | "staged" | "swapping" | "swapped" | "rollingBack" | null;
      /** A swapped-in version awaiting {@linkcode Deno.desktop.updater.confirm}. */
      pendingVersion: string | null;
      stagedVersion: string | null;
      /** The last version rolled back after failing to start. */
      rejected: string | null;
      /** Every version rolled back after failing to start (and newer than
       * the last confirmed one), oldest first: none is offered again. */
      rejectedVersions: string[];
      /** The highest manifest `sequence` this install has accepted. */
      manifestSequence: number | null;
      lastError: string | null;
      /** Launched by the updater after an update from this version. */
      updatedFrom: string | null;
      /** Launched after this version was rolled back. */
      rolledBackFrom: string | null;
      /** This is the first, unconfirmed launch of a new version. */
      trial: boolean;
    }

    /**
     * Full-app self-update: replaces the whole signed app (bundle, app
     * directory or AppImage), never patching it in place.
     *
     * Every manifest must be signed (ECDSA P-256) by the key baked into the
     * app at package time (deno.json `desktop.update.publicKey`); there is no
     * unsigned path. A manifest for another app, a version that is not newer
     * than the running one, an http URL, a download that is larger than
     * declared or hashes differently, an archive with unsafe entries, or a
     * staged app the OS signature check refuses (macOS: same Team ID +
     * Gatekeeper; Windows: same Authenticode signer) is refused with an
     * error whose `code` is an {@linkcode AppUpdateErrorCode}.
     *
     * ```ts
     * const u = Deno.desktop.updater;
     * if (u.status().trial) u.confirm(); // after the app proved healthy
     * const found = await u.check("https://updates.example.com/app.json");
     * if (found.available) {
     *   await u.download({ onProgress: (p) => console.log(p) });
     *   await u.stage();
     *   u.applyAndRelaunch();
     * }
     * ```
     *
     * An update not confirmed by its next launch is rolled back, and that
     * version is not offered again. Fires `"progress"` events (`detail:
     * { transferred, total }`) while downloading. A `check()` while a
     * download runs does not change what that download (and its `stage()`)
     * installs.
     *
     * **The manifest** the update host serves is a JSON envelope
     * `{ "signed": "<payload as a JSON string>", "signature": "<base64>" }`:
     * an ECDSA P-256 / SHA-256 signature (IEEE P1363 `r || s`, what WebCrypto
     * `sign` returns) over the bytes `"denext-app-update-v1\n" + signed`. The
     * payload: `{ "schema": 1, "app": "<desktop.app.identifier>", "version",
     * "minVersion"?, "platforms": { "<target>-<backend>": { "url", "sha256",
     * "size", "kind": "bundle" } }, "releaseNotes"?, "publishedAt",
     * "expiresAt", "sequence" }` (unknown keys are refused; a missing
     * `expiresAt` or `sequence` is `invalid_manifest`). `expiresAt` (RFC
     * 3339) refuses the manifest once it passes (`expired`); `sequence` (an
     * integer up to 2^53 - 1 that only grows) is remembered per install, and
     * a lower one is refused (`replayed`): an old manifest served again can't
     * hide newer releases. The platform key is
     * {@linkcode AppUpdateStatus.platform}, e.g.
     * `"aarch64-apple-darwin-webview"`.
     *
     * **The archive** is a `.tar.gz` holding exactly one top-level entry,
     * shaped like the install: the `<App>.app/` bundle on macOS, the app
     * directory on Windows and Linux, or the single `.AppImage` file.
     * Executables keep their mode bits (an executable packed without its
     * execute bit is refused as `bundle_mismatch`); hard links, devices,
     * absolute or `..` paths and symlinks leaving the archive are refused,
     * and symlinks are refused on Windows.
     *
     * **Signing.** On macOS a running app signed with a Developer ID only
     * takes a staged bundle with the same Team ID and signing identifier
     * that passes `codesign --verify --deep --strict` and Gatekeeper
     * (`spctl --assess`): sign it with the same identity and notarize
     * (and staple) it before publishing. On Windows a running executable
     * with a trusted Authenticode signature only takes a staged app whose
     * EVERY PE image (`.exe`, `.dll`, `.node`, ...) is signed by a
     * certificate with the same issuer and subject: sign them all. Linux
     * has no OS signature: the manifest signature and the SHA-256 are the
     * check. An unsigned or ad-hoc running app refuses every update unless
     * `stage({ allowUnsignedDev: true })` (dev only; it never weakens a
     * signed app). On every platform but AppImage the staged app's own
     * compiled version (deno.json `version`; on macOS also its
     * `CFBundleShortVersionString`) must be the manifest's version
     * (`version_mismatch`).
     *
     * @category Desktop
     * @experimental
     */
    export const updater: EventTarget & {
      /** Fetch and verify the signed manifest. */
      check(
        manifestUrl: string | URL,
        options?: AppUpdateFetchOptions,
      ): Promise<AppUpdateCheck>;
      /** Stream the verified archive next to the install (size-capped,
       * SHA-256 checked). */
      download(
        options?: AppUpdateFetchOptions & {
          onProgress?: (p: { transferred: number; total: number }) => void;
          signal?: AbortSignal;
          /** How long the download may go without receiving data (the
           * response, then each chunk) before it fails with `io`.
           * Default 60 000 ms. */
          stallTimeoutMs?: number;
        },
      ): Promise<{ version: string; size: number }>;
      /** Extract safely and check the staged app's OS code signature.
       * `allowUnsignedDev` (DEV ONLY) accepts an unsigned / ad-hoc running
       * app; it never weakens a signed one. */
      stage(options?: { allowUnsignedDev?: boolean }): Promise<{
        version: string;
        signature: { mode: string; identity: string | null };
      }>;
      /** Start the swap helper and quit (it relaunches the new version).
       * `quitting: false` when a `beforequit` / `close` listener refused;
       * `force: true` exits anyway. */
      applyAndRelaunch(options?: { force?: boolean }): { quitting: boolean };
      /** Confirm the running version after an update (deletes the previous
       * app, in the background). `false` when nothing was pending. */
      confirm(): boolean;
      status(): AppUpdateStatus;
      /** The class of the errors the steps throw. */
      readonly AppUpdateError: {
        new (code: AppUpdateErrorCode, message: string): AppUpdateError;
        readonly prototype: AppUpdateError;
      };
    };

    /** The connected displays, primary first. */
    export function screens(): Screen[];
    /** The primary display, or `null` when the backend can't list them. */
    export function getPrimaryScreen(): Screen | null;
    /** The app's windows as the OS stacks them right now, front to back,
     * by {@linkcode BrowserWindow.windowId}: the real z-order, which focus
     * history only approximates (a window raised without being focused, an
     * always-on-top window, a click on another app in between).
     *
     * Only windows that are on screen are listed: not a hidden or minimized
     * one, nor one on another Space, virtual desktop or workspace. An
     * embedded {@linkcode WebView} is not a window.
     *
     * `null` where the OS doesn't tell
     * ({@linkcode windowCapabilities}`().windowOrder`: a Wayland session).
     *
     * ```ts
     * const [front] = Deno.desktop.windowOrder() ?? [];
     * ```
     */
    export function windowOrder(): number[] | null;
    /** Where the pointer is on the screen, which mouse buttons are held and
     * which of the app's windows is under it, asked of the OS at each call.
     *
     * A page hears pointer events only inside its own window (and, with
     * pointer capture, relative to it). This answers anywhere on the screen
     * and whichever window started the gesture, so a drag from one window
     * of the app to another can follow the pointer: call it once per frame
     * while a button is held, and stop when `buttons` is `0`.
     *
     * `null` where the OS doesn't tell
     * ({@linkcode windowCapabilities}`().pointer`: a Wayland session).
     *
     * ```ts
     * const p = Deno.desktop.pointer();
     * if (p?.windowId != null) {
     *   // the pointer is over the window with that id, at (p.x, p.y)
     * }
     * ```
     */
    export function pointer(): PointerState | null;
    /** What window features this backend supports on this OS. */
    export function windowCapabilities(): WindowCapabilities;
    /** Whether {@linkcode BrowserWindow.createWebView} works here, the
     * engine, and what its {@linkcode WebView}s can do. */
    export function webViewCapabilities(): WebViewCapabilities;
    /** Whether this application is currently active / foreground (works even
     * with zero windows open). */
    export function isActive(): boolean;
    /** Register a listener fired when the application becomes active /
     * foreground (works even with zero windows open). Returns an unsubscribe
     * function. */
    export function onActivate(listener: () => void): () => void;
    /** Register a listener fired when the application becomes inactive /
     * background (works even with zero windows open). Returns an unsubscribe
     * function. */
    export function onDeactivate(listener: () => void): () => void;
    /** Read the current OS-level accessibility settings. */
    export function getAccessibilitySettings(): AccessibilitySettings;
    /** Register a listener fired whenever OS-level accessibility settings
     * change. Returns an unsubscribe function. */
    export function onAccessibilityChange(
      listener: (settings: AccessibilitySettings) => void,
    ): () => void;
    /** Load an unpacked browser extension into a {@linkcode WebView} partition. */
    export function loadWebViewExtension(
      partition: string | null,
      path: string,
    ): Promise<WebViewExtensionInfo>;
    /** List loaded browser extensions for a {@linkcode WebView} partition. */
    export function listWebViewExtensions(
      partition?: string | null,
    ): Promise<WebViewExtensionInfo[]>;
    /** Enable or disable a loaded browser extension in a partition. */
    export function setWebViewExtensionEnabled(
      partition: string | null,
      id: string,
      enabled: boolean,
    ): Promise<void>;
    /** Remove a loaded browser extension from a partition. */
    export function removeWebViewExtension(
      partition: string | null,
      id: string,
    ): Promise<void>;
    /** Open an extension action popup anchored to `viewId`. */
    export function openWebViewExtensionPopup(
      partition: string | null,
      id: string,
      viewId: number,
    ): void;
    /** Answer a pending extension permission prompt `requestId`. */
    export function respondWebViewExtensionPermission(
      requestId: number,
      allow: boolean,
    ): void;
    /** List cookies in a {@linkcode WebView} partition (including `HttpOnly`),
     * optionally filtered to `domain`. */
    export function listWebViewCookies(
      partition?: string | null,
      domain?: string,
    ): Promise<WebViewCookie[]>;
    /** Delete matching cookie(s) in a {@linkcode WebView} partition; returns
     * the number of deleted cookies. */
    export function deleteWebViewCookie(
      partition: string | null,
      cookie: WebViewCookieDescriptor,
    ): Promise<number>;

    /** A kind of browsing data {@linkcode Deno.desktop.clearBrowsingData}
     * clears: `"cookies"`; `"cache"` (the HTTP cache and the engine's other
     * caches of fetched resources); `"storage"` (localStorage,
     * sessionStorage, IndexedDB, Web SQL, the file system / OPFS);
     * `"serviceWorkers"` (registrations and Cache Storage); `"history"`
     * (the history the engine keeps, never a live view's back / forward
     * list); `"passwords"` (saved passwords and autofill, where the engine
     * stores them).
     *
     * @category Desktop
     * @experimental
     */
    export type ClearBrowsingDataKind =
      | "cookies"
      | "cache"
      | "storage"
      | "serviceWorkers"
      | "history"
      | "passwords";

    /** Options of {@linkcode Deno.desktop.clearBrowsingData}.
     *
     * @category Desktop
     * @experimental
     */
    export interface ClearBrowsingDataOptions {
      /** The partition ({@linkcode WebViewOptions.partition}).
       * @default {"webview:default"} */
      partition?: string;
      /** What to clear. @default {"all"} */
      kinds?: ClearBrowsingDataKind[] | "all";
      /** Clear only what was stored or changed at or after this time (a
       * `Date` or milliseconds since the UNIX epoch); absent or `0`:
       * everything. */
      since?: Date | number;
    }

    /** What {@linkcode Deno.desktop.clearBrowsingData} resolves with.
     *
     * @category Desktop
     * @experimental
     */
    export interface ClearBrowsingDataResult {
      /** The requested kinds this engine could not clear (for this
       * partition now, or for `since`), left as they are; every other one
       * was cleared. Empty when all were. */
      unsupported: ClearBrowsingDataKind[];
      /** Why those weren't cleared (absent when all were). */
      reason?: string;
    }

    /** Clears a {@linkcode WebView} partition's browsing data, whether or
     * not a view of it is open (a persistent partition with no live view
     * on disk, where the engine allows). The partition's views keep their
     * pages and history: a reload sees the cleared state. Never the app's
     * own storage.
     *
     * Rejects with a {@linkcode WebViewError}: `invalid` (a bad
     * partition name, no kinds or an unknown one, a `since` before the
     * epoch), `unsupported` (where
     * `webViewCapabilities().clearData` is `false`), `failed` (the engine
     * failed; some kinds may have been cleared).
     *
     * ```ts
     * const { unsupported } = await Deno.desktop.clearBrowsingData({
     *   partition: "persist:main",
     *   kinds: ["cookies", "storage"],
     * });
     * ```
     *
     * Not available in workers.
     *
     * @category Desktop
     * @experimental
     */
    export function clearBrowsingData(
      options?: ClearBrowsingDataOptions,
    ): Promise<ClearBrowsingDataResult>;

    /** Whether the app is the OS's default web browser, as
     * {@linkcode Deno.desktop.defaultBrowser} reports it.
     *
     * @category Desktop
     * @experimental
     */
    export interface DefaultBrowserStatus {
      /** The default for both `http` and `https`. */
      isDefault: boolean;
      /** `defaultBrowser.set()` can make it so. Always `false` on Windows,
       * where only the user chooses (`set()` opens Settings there). */
      canSet: boolean;
      /** Why `canSet` is `false` (no app bundle, its Info.plist / `.desktop`
       * entry / registration doesn't declare `http` and `https`, no
       * `xdg-settings`); absent otherwise. */
      reason?: string;
      /** The default for each scheme. */
      schemes: { http: boolean; https: boolean };
    }

    /** How `defaultBrowser.set()` ended: `"ok"` (the app is the default,
     * or already was); `"declined"` (the user kept another browser in
     * macOS's confirmation, or the OS left the default as it was);
     * `"settings-opened"` (Windows: Settings > Default apps opened at the
     * app for the user to pick it); `"not-supported"` (the app can't be
     * the default as installed: the status's `reason` says why, or this
     * backend has no default-browser support); `"failed"` (the OS call
     * failed).
     *
     * @category Desktop
     * @experimental
     */
    export type DefaultBrowserSetResult =
      | "ok"
      | "declined"
      | "settings-opened"
      | "not-supported"
      | "failed";

    /** The OS's default web browser: whether the app is it, and asking to
     * become it. macOS: LaunchServices (the app bundle must declare `http`
     * / `https` URL types and an HTML document type; `set()` asks the user
     * to confirm). Windows: the association registry (only the user
     * chooses: `set()` opens Settings > Default apps at the app). Linux:
     * `xdg-settings` against the app's `.desktop` entry, which must list
     * `x-scheme-handler/http`, `x-scheme-handler/https` and `text/html`.
     * The WebView and CEF backends; elsewhere, and outside a desktop app,
     * `status()` resolves `canSet: false` with a `reason` and `set()`
     * resolves `"not-supported"`.
     *
     * Both need unscoped `--allow-sys`: without it they reject with
     * `Deno.errors.NotCapable`. Both ask the OS off the JavaScript thread
     * (Linux runs `xdg-settings`); `set()` settles once the OS, or the user
     * in its confirmation, answered: call it on a user's action.
     *
     * ```ts
     * const { isDefault, canSet } = await Deno.desktop.defaultBrowser.status();
     * if (!isDefault && canSet) {
     *   const { result } = await Deno.desktop.defaultBrowser.set();
     * }
     * ```
     *
     * Not available in workers.
     *
     * @category Desktop
     * @experimental
     */
    export const defaultBrowser: {
      /** Whether the app is the default web browser. Rejects with an
       * `Error` (the OS's reason) when the OS can't say. */
      status(): Promise<DefaultBrowserStatus>;
      /** Asks to make the app the default web browser: how it ended and
       * the status afterwards. */
      set(): Promise<
        { result: DefaultBrowserSetResult; status: DefaultBrowserStatus }
      >;
    };

    /** A content rule action (`"action": { "type": ... }` in a rule list):
     * `"block"` (the request is not made), `"block-cookies"` (it is made
     * without cookies, and sets none), `"css-display-none"` (the rule's
     * `selector` is hidden), `"ignore-previous-rules"` (the list's earlier
     * matching rules don't act) and `"make-https"` (an `http:` URL is loaded
     * over `https:`).
     *
     * @category Desktop
     * @experimental
     */
    export type ContentRuleAction =
      | "block"
      | "block-cookies"
      | "css-display-none"
      | "ignore-previous-rules"
      | "make-https";

    /** What `contentRules.compile()` resolves with.
     *
     * @category Desktop
     * @experimental
     */
    export interface ContentRulesCompileResult {
      /** The actions the list uses that this engine does not enforce
       * (WebView2: `"block-cookies"`): those rules are kept but have no
       * effect here. Empty when every rule acts. */
      unenforced: ContentRuleAction[];
    }

    /** How `contentRules.compile()` rejects when the list is refused: a
     * {@linkcode WebViewError} with code `"invalid"`, and `ruleIndex` when
     * one rule is at fault.
     *
     * @category Desktop
     * @experimental
     */
    export interface ContentRulesError extends WebViewError {
      /** The 0-based index of the rule at fault; absent when the fault is
       * the whole list's (not JSON, not an array, too many rules) or the
       * engine's compiler gave no index. */
      ruleIndex?: number;
    }

    /** Content blocking in the app's {@linkcode WebView}s: rule lists in
     * Safari's content-blocker JSON format (`[{ "trigger": { "url-filter",
     * ... }, "action": { "type", ... } }]`), compiled and installed under an
     * identifier, then applied to one view or to every view of a
     * partition. Every engine checks a list the same way first (no
     * `load-context`, `if-frame-url`, `request-method`, `notify`,
     * `redirect` or unknown fields: they are refused, never ignored). The
     * views' next requests and documents see a change; a page already
     * loaded keeps what it has until it reloads.
     *
     * Where `webViewCapabilities().contentBlocking` is `false` (and
     * outside a desktop app) every call rejects or throws a
     * {@linkcode WebViewError} with code `"unsupported"`, `actions()` is
     * empty and `blockedCount()` is `null`. Identifiers are 1 to 64
     * characters of `[A-Za-z0-9._:-]`, the first alphanumeric.
     *
     * ```ts
     * const { unenforced } = await Deno.desktop.contentRules.compile(
     *   "ads",
     *   JSON.stringify([{
     *     trigger: { "url-filter": "ads\\.example\\.com" },
     *     action: { type: "block" },
     *   }]),
     * );
     * Deno.desktop.contentRules.setForPartition("persist:browser", ["ads"]);
     * Deno.desktop.contentRules.allowSites(view.id, ["example.org"]);
     * ```
     *
     * Not available in workers.
     *
     * @category Desktop
     * @experimental
     */
    export const contentRules: {
      /** Compiles `json` (at most 150,000 rules in at most 32 MiB) and
       * installs it as `identifier`, replacing the list of that name (the
       * views and partitions using it switch to the new one). Resolves once
       * it is applied wherever it is assigned. Rejects with a
       * {@linkcode ContentRulesError} (`invalid`), or a
       * {@linkcode WebViewError}: `limit` (64 lists are installed already),
       * `unsupported`, `failed` (the previous list of that name stays). */
      compile(
        identifier: string,
        json: string,
      ): Promise<ContentRulesCompileResult>;
      /** Removes the list installed as `identifier` from every view and
       * partition. Rejects with a {@linkcode WebViewError}: `invalid` (no
       * list of that name), `unsupported`, `failed`. */
      remove(identifier: string): Promise<void>;
      /** The lists web view `webviewId` ({@linkcode WebView.id}) applies, in
       * order, instead of its partition's (`[]`: none); `null`: its
       * partition's again, as a new view does. A popup view starts with its
       * opener's. Throws a {@linkcode WebViewError}: `invalid` (a list not
       * installed, one listed twice, more than 16), `closed`,
       * `unsupported`. */
      set(webviewId: number, identifiers: string[] | null): void;
      /** The lists the views of `partition` ({@linkcode WebViewOptions.partition};
       * `"webview:default"` for the default) apply when they have none of
       * their own, now and when created later (`[]`: none). Throws as
       * {@linkcode contentRules.set} does. */
      setForPartition(partition: string, identifiers: string[]): void;
      /** The sites the user trusts in web view `webviewId`: on a page whose
       * top-level host is one of `hosts` or a subdomain of one, none of the
       * view's lists act (`[]`: none). Hosts are ASCII domains (punycode
       * for an IDN; a leading `*.` or `.` is the same site), at most 1024.
       * From the view's next top-level navigation. Throws a
       * {@linkcode WebViewError}: `invalid` (a host that is not a domain),
       * `closed`, `unsupported`. */
      allowSites(webviewId: number, hosts: string[]): void;
      /** The requests web view `webviewId`'s lists blocked since its last
       * top-level navigation started; `null` for an unknown view and where
       * the engine can't count them
       * (`webViewCapabilities().contentBlockedCount`). */
      blockedCount(webviewId: number): number | null;
      /** The actions this engine enforces (empty: none, or no content
       * blocking). */
      actions(): ContentRuleAction[];
    };

    /** An autofill event's `kind`:
     *
     * - `"form-found"`: login forms appeared or changed (`forms`); answer
     *   with an `offer` or `none`.
     * - `"focus"`: a reported field got focus; answer with an `offer` or
     *   `none`.
     * - `"key-icon"`: the user clicked a field's key icon; answer with a
     *   `fill` (only when `userActivation` is true) or `none`.
     * - `"pick"`: the user picked a chooser entry (an offered account's
     *   `id`, or `"generate"`); answer with a `fill` (only when
     *   `userActivation` is true) or `none`.
     * - `"submit"`: a form was submitted, with its `values`; takes no
     *   answer.
     *
     * @category Desktop
     * @experimental
     */
    export type AutofillEventKind =
      | "form-found"
      | "focus"
      | "key-icon"
      | "pick"
      | "submit";

    /** The frame an autofill event comes from, as the engine reports it
     * (never the page's own say).
     *
     * @category Desktop
     * @experimental
     */
    export interface AutofillFrame {
      /** The frame's origin. */
      origin: string;
      /** The origin of the top-level document. */
      topOrigin: string;
      /** The frame is same-origin with every ancestor. */
      sameOriginWithAncestors: boolean;
    }

    /** A fillable input of a login form. Ids are the hook's: opaque, stable
     * for the element's life.
     *
     * @category Desktop
     * @experimental
     */
    export interface AutofillField {
      id: string;
      /** The input's `type`. */
      type: string;
      /** The raw `autocomplete` attribute. */
      autocomplete?: string;
      minLength?: number;
      maxLength?: number;
      pattern?: string;
    }

    /** A login form (or the document's inputs outside a form).
     *
     * @category Desktop
     * @experimental
     */
    export interface AutofillForm {
      formId: string;
      fields: AutofillField[];
    }

    /** What every autofill event carries.
     *
     * @category Desktop
     * @experimental
     */
    export interface AutofillEventBase {
      /** The event's id (answered at most once). */
      id: number;
      /** The web view ({@linkcode WebView.id}); `0` for a window's own
       * page. */
      webviewId: number;
      /** The window. */
      windowId: number;
      /** The view's partition; `null` for a window's own page. */
      partition: string | null;
      frame: AutofillFrame;
    }

    /** An event of a page's login forms, as the autofill handler receives
     * it (laufey's event document, parsed). No event but `"submit"`
     * carries a field's value, and none carries the page's URL (only
     * origins).
     *
     * @category Desktop
     * @experimental
     */
    export type AutofillEvent =
      | AutofillEventBase & { kind: "form-found"; forms: AutofillForm[] }
      | AutofillEventBase & { kind: "focus"; formId: string; fieldId: string }
      | AutofillEventBase & {
        kind: "key-icon";
        formId: string;
        fieldId: string;
        /** A trusted click while the document had transient activation. */
        userActivation: boolean;
      }
      | AutofillEventBase & {
        kind: "pick";
        formId: string;
        /** An offered account's `id`, or `"generate"`. */
        accountId: string;
        userActivation: boolean;
      }
      | AutofillEventBase & {
        kind: "submit";
        formId: string;
        /** The form's non-empty fields' values, by field id. */
        values: Record<string, string>;
        userActivation: boolean;
      };

    /** An account an `offer` lists in the chooser (only `label` is shown).
     *
     * @category Desktop
     * @experimental
     */
    export interface AutofillAccount {
      /** Non-empty, and not `"generate"`. */
      id: string;
      /** Non-empty. */
      label: string;
      site?: string;
    }

    /** An autofill handler's answer:
     *
     * - `offer` (to `"form-found"` / `"focus"`): a key icon at the end of
     *   each of `fields`, opening a chooser of the `accounts` (at most 64;
     *   plus "Suggest a strong password" when `generate`). No values.
     * - `fill` (to `"key-icon"` / `"pick"` whose `userActivation` is true):
     *   the fields' values, by field id (at most 64, each at most 4096
     *   bytes).
     * - `none` (to any but `"submit"`): clears the event's forms' offers.
     *
     * @category Desktop
     * @experimental
     */
    export type AutofillAnswer =
      | {
        kind: "offer";
        fields: string[];
        accounts: AutofillAccount[];
        generate?: boolean;
      }
      | { kind: "fill"; values: Record<string, string> }
      | { kind: "none" };

    /** The handler {@linkcode setAutofillHandler} installs: an answer, or
     * `undefined` for none.
     *
     * @category Desktop
     * @experimental
     */
    export type AutofillHandler = (
      event: AutofillEvent,
    ) =>
      | AutofillAnswer
      | undefined
      | void
      | Promise<AutofillAnswer | undefined | void>;

    /** The `detail` of the `"autofillrefused"` event.
     *
     * @category Desktop
     * @experimental
     */
    export interface AutofillRefusedDetail {
      /** The event's id. */
      id: number;
      /** The event's kind. */
      kind: AutofillEventKind;
      /** The kind of answer refused. */
      answer: AutofillAnswer["kind"];
    }

    /** Where the autofill hook works (all `false`: it never fires here).
     *
     * @category Desktop
     * @experimental
     */
    export interface AutofillCapabilities {
      /** The hook's script and message handler run in a script world of
       * their own: page script can neither post events nor read offers or
       * fills (WKWebView on macOS 11+, WebKitGTK 2.40+). */
      isolatedWorld: boolean;
      /** The hook's script shares the page's world (reserved; no engine
       * reports it yet). */
      mainWorld: boolean;
      /** Forms in iframes same-origin with every ancestor are reported. */
      sameOriginFrames: boolean;
      /** Forms in cross-origin iframes are reported too (WKWebView), with
       * the frame's own origin and `sameOriginWithAncestors: false`. */
      crossOriginFrames: boolean;
    }

    /** Makes the app its pages' password manager: `handler` receives what
     * the login forms of every web view's and window's page do (in every
     * partition, ephemeral ones included: each event names its partition),
     * and its answer (returned or resolved) goes back once. The runtime
     * draws the key icon and the account chooser and fills the fields; the
     * app only decides. Pages loaded after the first call run the hook.
     * `null` removes the handler.
     *
     * `undefined`, a throw, a rejection or a value of another shape is no
     * answer, which the event needs none of; a `"submit"` takes none. An
     * answer the event can't take (values in an `offer`, a `fill` to
     * anything but a user's click) is refused and reported as the
     * `"autofillrefused"` event on `Deno.desktop`. The events the handler
     * hasn't answered when it is replaced or removed are answered `none`,
     * and its late answers dropped.
     *
     * Returns `true` where the backend has the hook
     * ({@linkcode autofillCapabilities}: WKWebView on macOS 11+, WebKitGTK
     * 2.40+), `false` elsewhere (WebView2, CEF, outside a desktop app),
     * where the handler is kept but never called. Throws a `TypeError` for
     * a handler that is neither a function nor `null`.
     *
     * ```ts
     * Deno.desktop.setAutofillHandler(async (event) => {
     *   if (event.kind === "form-found") {
     *     const accounts = await vault.accountsFor(event.frame.origin);
     *     const fields = event.forms.flatMap((f) => f.fields.map((x) => x.id));
     *     return { kind: "offer", fields, accounts, generate: true };
     *   }
     *   if (event.kind === "pick" && event.userActivation) {
     *     return { kind: "fill", values: await vault.fill(event) };
     *   }
     *   if (event.kind === "submit") await vault.offerToSave(event);
     * });
     * ```
     *
     * Not available in workers.
     *
     * @category Desktop
     * @experimental
     */
    export function setAutofillHandler(
      handler: AutofillHandler | null,
    ): boolean;

    /** Where the autofill hook works here (all `false` outside a desktop
     * app).
     *
     * Not available in workers.
     *
     * @category Desktop
     * @experimental
     */
    export function autofillCapabilities(): AutofillCapabilities;

    /** A FedCM request's `kind`:
     *
     * - `"choose"`: show the `accounts` in an account chooser; answer with
     *   the one the user picked (`{ accountId }`) or `{ cancel: true }`.
     * - `"signin-needed"`: the identity provider has no account for this
     *   request; the app may open `loginUrl` (in a popup or tab of the
     *   same partition) and answer `{ retry: true }` while `canRetry` is
     *   true, or `{ cancel: true }`.
     *
     * @category Desktop
     * @experimental
     */
    export type FedcmRequestKind = "choose" | "signin-needed";

    /** The page's `mode`: `"active"` needs the user's click (transient
     * activation), `"passive"` doesn't.
     *
     * @category Desktop
     * @experimental
     */
    export type FedcmMode = "passive" | "active";

    /** The page's `context`, for the chooser's wording.
     *
     * @category Desktop
     * @experimental
     */
    export type FedcmContext = "signin" | "signup" | "use" | "continue";

    /** The relying party: the requesting page's origin as the engine
     * reports it, never the page's own say.
     *
     * @category Desktop
     * @experimental
     */
    export interface FedcmRelyingParty {
      origin: string;
      /** The top-level document's origin. */
      topOrigin: string;
    }

    /** The identity provider, from its config file and the relying party's
     * client metadata. The members besides `configURL` and `origin` appear
     * only when the provider gave them. The runtime never fetches
     * `iconUrl`: an app that shows it fetches it itself, uncredentialed.
     *
     * @category Desktop
     * @experimental
     */
    export interface FedcmIdentityProvider {
      configURL: string;
      origin: string;
      name?: string;
      iconUrl?: string;
      brandColor?: string;
      /** The relying party's terms of service. */
      termsUrl?: string;
      /** The relying party's privacy policy. */
      privacyUrl?: string;
    }

    /** An account the identity provider offers. Each member besides `id`
     * and `returning` appears only when the provider gave it. The runtime
     * never fetches `pictureUrl`: an app that shows it fetches it itself,
     * uncredentialed.
     *
     * @category Desktop
     * @experimental
     */
    export interface FedcmAccount {
      /** What `{ accountId }` answers with. */
      id: string;
      name?: string;
      email?: string;
      tel?: string;
      username?: string;
      givenName?: string;
      pictureUrl?: string;
      /** The account has used this relying party before. */
      returning: boolean;
      loginHints?: string[];
      domainHints?: string[];
    }

    /** What every FedCM request carries.
     *
     * @category Desktop
     * @experimental
     */
    export interface FedcmRequestBase {
      /** The request's id. */
      id: number;
      /** The web view ({@linkcode WebView.id}). */
      webviewId: number;
      /** The window. */
      windowId: number;
      /** The view's partition (`""` when it has none). */
      partition: string;
      rp: FedcmRelyingParty;
      idp: FedcmIdentityProvider;
      mode: FedcmMode;
      context: FedcmContext;
      /** Answers the request (also after the handler returned
       * `undefined`, or after a refused answer). `true` when it was taken;
       * `false` when it was refused (reported as `"fedcmrefused"`; the
       * request still waits) or the request is no longer waiting. */
      respond(answer: FedcmAnswer): boolean;
    }

    /** A page's FedCM request, as the FedCM handler receives it (laufey's
     * event document, parsed, plus `respond`).
     *
     * @category Desktop
     * @experimental
     */
    export type FedcmRequest =
      | FedcmRequestBase & { kind: "choose"; accounts: FedcmAccount[] }
      | FedcmRequestBase & {
        kind: "signin-needed";
        /** The provider's login page, with the page's login and domain
         * hints. */
        loginUrl: string;
        /** `false` once the one retry was used: only `{ cancel: true }`
         * is taken then. */
        canRetry: boolean;
      };

    /** A FedCM handler's answer: `{ accountId }` (one of a `"choose"`
     * request's accounts; `disclosureTextShown: true` when the app showed
     * the relying party's terms and privacy links for a new account),
     * `{ retry: true }` (a `"signin-needed"` request whose `canRetry` is
     * true: the accounts are fetched once more, and a new request
     * follows) or `{ cancel: true }` (the page's promise rejects
     * `NotAllowedError`).
     *
     * @category Desktop
     * @experimental
     */
    export type FedcmAnswer =
      | { accountId: string; disclosureTextShown?: boolean }
      | { retry: true }
      | { cancel: true };

    /** The handler {@linkcode setFedcmHandler} installs: an answer, or
     * `undefined` to answer later with `request.respond()`.
     *
     * @category Desktop
     * @experimental
     */
    export type FedcmHandler = (
      request: FedcmRequest,
    ) =>
      | FedcmAnswer
      | undefined
      | void
      | Promise<FedcmAnswer | undefined | void>;

    /** The `detail` of the `"fedcmrefused"` event.
     *
     * @category Desktop
     * @experimental
     */
    export interface FedcmRefusedDetail {
      /** The request's id. */
      id: number;
      /** The request's kind. */
      kind: FedcmRequestKind;
    }

    /** The `detail` of the `"fedcmcancel"` event.
     *
     * @category Desktop
     * @experimental
     */
    export interface FedcmCancelDetail {
      /** The request's id. */
      id: number;
    }

    /** Where FedCM works (both `false`: requests never reach the handler
     * here).
     *
     * @category Desktop
     * @experimental
     */
    export interface FedcmCapabilities {
      /** The page's shim forwards to the runtime's own script world, which
       * adds what the page must not be able to say: its origin and user
       * activation (WKWebView on macOS 11+, WebKitGTK 2.40+). */
      isolatedWorld: boolean;
      /** The same shim in the page's own world (reserved for WebView2; no
       * engine reports it yet). */
      mainWorld: boolean;
    }

    /** Makes the app the browser UI of its web views' FedCM: a page's
     * `navigator.credentials.get({ identity })` is carried out by the
     * runtime, which makes every request to the identity provider itself
     * under FedCM's privacy rules, and `handler` only shows the account
     * chooser. Without a handler a page's request rejects
     * `NotAllowedError` before anything is fetched. `null` removes the
     * handler.
     *
     * What the handler returns or resolves goes back as the answer;
     * `undefined` leaves the request waiting for `request.respond()`. A
     * throw or a rejection cancels it. An answer the request doesn't take
     * (an account it didn't offer, `retry` on a chooser or after the one
     * retry, another shape) is refused and reported as the
     * `"fedcmrefused"` event on `Deno.desktop`; the request still waits,
     * so `request.respond()` may answer again. A request the page ends
     * first (an abort, a navigation, the view closing) fires
     * `"fedcmcancel"` with its id, and answers to it are dropped. The
     * requests the handler hasn't answered when it is replaced or removed
     * are cancelled.
     *
     * The runtime never fetches `pictureUrl` or `iconUrl`, and never logs
     * a request or an answer.
     *
     * Returns `true` where the backend has FedCM
     * ({@linkcode fedcmCapabilities}: WKWebView on macOS 11+, WebKitGTK
     * 2.40+), `false` elsewhere (WebView2, CEF, outside a desktop app),
     * where the handler is kept but never called. Throws a `TypeError` for
     * a handler that is neither a function nor `null`.
     *
     * ```ts
     * Deno.desktop.setFedcmHandler((request) => {
     *   if (request.kind === "signin-needed") {
     *     // Retry once the user closed the provider's login tab.
     *     openLoginTab(request.loginUrl, request.partition, () =>
     *       request.respond(
     *         request.canRetry ? { retry: true } : { cancel: true },
     *       ));
     *     return;
     *   }
     *   chooser.show(request.idp, request.accounts, (accountId) =>
     *     request.respond(accountId ? { accountId } : { cancel: true }));
     * });
     * Deno.desktop.addEventListener("fedcmcancel", (e) => {
     *   chooser.close(e.detail.id);
     * });
     * ```
     *
     * Not available in workers.
     *
     * @category Desktop
     * @experimental
     */
    export function setFedcmHandler(handler: FedcmHandler | null): boolean;

    /** Where FedCM works here (both `false` outside a desktop app).
     *
     * Not available in workers.
     *
     * @category Desktop
     * @experimental
     */
    export function fedcmCapabilities(): FedcmCapabilities;
    /** What this session provides: the tray host, the Secret Service, the
     * notification server, the session type, the xdg-desktop-portal
     * versions and the cookie store. Resolves to `null` outside a desktop
     * app. Probed off the JavaScript thread: on Linux the first call may
     * take a few seconds (xdg-desktop-portal starting). Read it again on
     * `"platformfeatureschanged"`. */
    export function platformFeatures(): Promise<PlatformFeatures | null>;
    /** Opens a link in the user's browser, or a `mailto:` link in their
     * mail program. Only `http:`, `https:` and `mailto:` URLs of printable
     * ASCII (percent-encode anything else): any other value is a
     * `TypeError`. Returns `true` when the system's opener was started,
     * `false` outside a desktop app or when it could not be.
     *
     * It runs the system's opener (`open` on macOS, `xdg-open` on Linux,
     * `rundll32` on Windows) and needs the run permission for it, as
     * `new Deno.Command("open", …)` does. Use it instead of that command:
     * in an app the kernel sandbox holds
     * ({@linkcode PlatformFeatures.kernelSandbox} is `"kernel"`), a program
     * the app starts inherits the sandbox and can't open anything outside
     * it, while this goes through a helper started before the sandbox
     * applied. */
    export function openExternal(url: string): boolean;
    /** How the user set up title bars (the buttons on each side, the
     * double-click action, the colour scheme, the accent colour), for an app
     * that draws its own title bar. Resolves to `null` outside a desktop app
     * and on a backend that can't say (the Winit backend on macOS and
     * Windows). Read off the JavaScript thread: on Linux the first call may
     * wait for xdg-desktop-portal to start. Read it again on
     * `"titlebarpreferenceschanged"`. */
    export function titleBarPreferences(): Promise<
      TitleBarPreferences | null
    >;

    /** Quit the app, like Electron's `app.quit()`: fires a cancelable
     * `"beforequit"` here, then a cancelable `close` on every open window;
     * if any listener calls `preventDefault()`, nothing happens and this
     * returns `false`. Otherwise the app shuts down as when its last window
     * closes (the remaining windows close without another event) and this
     * returns `true`.
     *
     * The OS's own quits run this too: on macOS Cmd+Q, the `quit` role, the
     * Dock's Quit and a logout, on Windows the session ending
     * (WM_QUERYENDSESSION), so listeners can refuse them, though a session end
     * may go on anyway ({@linkcode cancelQuit}). The OS isn't held for long: a
     * plain quit is answered at once, and one nobody answers goes ahead after
     * 5 s. A session end (`reason: "session-end"`) stays held after a
     * listener's `preventDefault()`, so a page across a bridge can still
     * decide: call {@linkcode quit} again to let it go or
     * {@linkcode cancelQuit} to ask the OS to stop it, within 10 s on macOS and
     * 4 s on Windows, when the session goes on ending and the app quits. A Windows tray menu's `quit` role quits at
     * once and asks nobody. */
    export function quit(): boolean;

    /** Ask the OS to stop the session end it is waiting on, held by a
     * `"beforequit"` or `close` listener. This is a request the OS may not
     * honour, and `true` says only that it was made. On macOS 26 a refused
     * logout stopped for an app with a Dock icon, with an alert that offers to
     * try again, and went on anyway for an accessory app (no Dock icon). Windows
     * gets `FALSE` from `WM_QUERYENDSESSION`, and the user can still force it; a
     * real Windows logoff hasn't been tested. `false` when no session end is
     * held, which includes one past its deadline: this can only refuse in time,
     * never hold the OS longer. */
    export function cancelQuit(): boolean;

    /** `true`: the app server's requests through the scheme bridge carry
     * `x-deno-desktop-frame: main` (the window's top-level page) or `sub` (a
     * frame inside it), set from the engine's own record of the requesting
     * frame after every copy the client sent is dropped. Absent where the
     * engine doesn't say (WebView2, WebKitGTK). */
    export const marksFrames: true;

    /** `true`: each {@linkcode Deno.BrowserWindow} fires a cancelable
     * `"willnavigate"` before its navigation guard decides. */
    export const navigationEvents: true;

    /** **denext extension** (Brainwires/deno, not upstream Deno): `true`:
     * this runtime knows the native tree ({@linkcode BrowserWindow.nativeTree},
     * its `"nativetree"` event and {@linkcode WindowCapabilities.nativeTree}).
     * Absent on upstream Deno and older runtimes, so
     * `Deno.desktop.nativeTree === true` feature-probes the API; whether
     * this backend has a tree is `windowCapabilities().nativeTree`. */
    export const nativeTree: true;

    /** Set the app's own application menu, owned by no window, so it can be
     * updated after every window closed (a tray app, one kept running).
     * macOS shows it whenever the key window has no menu of its own
     * ({@linkcode BrowserWindow.setApplicationMenu}) and while no window is
     * open; its clicks fire {@linkcode onmenuclick} with `windowId` 0.
     * Windows and Linux have no app menu bar: there it is set on every
     * window, open now or opened later. `null` removes it. */
    export function setApplicationMenu(menu: MenuItem[] | null): void;

    /** The menu bar as macOS shows it now, read back from AppKit (for
     * self-tests): the key window's menu, else the app's own
     * ({@linkcode setApplicationMenu}), else the default one. `null` on
     * Windows and Linux, where a menu bar belongs to its window
     * ({@linkcode BrowserWindow.getApplicationMenu}). */
    export function getApplicationMenu(): MenuSnapshotItem[] | null;

    /** Whether the app quits when its last window closes (default `true`).
     * Creating a {@linkcode Deno.Tray} sets it to `false` unless the app set
     * it itself, so a tray / menu-bar app keeps running with no window;
     * destroying the tray does not quit the app (call {@linkcode quit}).
     * On macOS an app hidden from the Dock (`Deno.dock.setVisible(false)`)
     * also keeps running. A tray-only app that should never show its first
     * window sets `desktop.initialWindow.showOnFirstLoad: false` in
     * deno.json (or `"initialWindow"` in `.deno-desktop/app.json`); the
     * window is also left alone once the app calls `show()`, `hide()` or
     * `close()` on it before it first loads. */
    export let quitOnLastWindowClosed: boolean;

    export let ondisplaychanged: ((ev: Event) => any) | null;
    export let onplatformfeatureschanged: ((ev: Event) => any) | null;
    export let onbeforequit: ((ev: Event) => any) | null;
    export let onmenuclick:
      | ((ev: CustomEvent<AppMenuClickDetail>) => any)
      | null;
    export let onopenurl:
      | ((ev: CustomEvent<OpenUrlDetail>) => any)
      | null;
    export let onopenfile:
      | ((ev: CustomEvent<OpenFileDetail>) => any)
      | null;
    export let onsecondinstance:
      | ((ev: CustomEvent<SecondInstanceDetail>) => any)
      | null;
    export let onnotificationresponse:
      | ((ev: CustomEvent<NotificationResponseDetail>) => any)
      | null;

    export function addEventListener<K extends keyof DesktopEventMap>(
      type: K,
      listener: (ev: DesktopEventMap[K]) => any,
      options?: boolean | AddEventListenerOptions,
    ): void;
    export function addEventListener(
      type: string,
      listener: EventListenerOrEventListenerObject,
      options?: boolean | AddEventListenerOptions,
    ): void;
    export function removeEventListener<K extends keyof DesktopEventMap>(
      type: K,
      listener: (ev: DesktopEventMap[K]) => any,
      options?: boolean | EventListenerOptions,
    ): void;
    export function removeEventListener(
      type: string,
      listener: EventListenerOrEventListenerObject,
      options?: boolean | EventListenerOptions,
    ): void;
    export function dispatchEvent(event: Event): boolean;
  }
}
