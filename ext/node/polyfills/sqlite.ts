// Copyright 2018-2026 the Deno authors. MIT license.

(function () {
const { core, primordials } = __bootstrap;
const {
  DatabaseSync: DatabaseSyncOp,
  op_node_database_backup_finish,
  op_node_database_backup_init,
  op_node_database_backup_step,
  op_node_sqlite_set_query_trace,
  Session,
  StatementSync,
} = core.ops;
const { setTimeout } = core.loadExtScript("ext:deno_node/timers.ts");
const lazyDiagnosticsChannel = core.createLazyLoader(
  "node:diagnostics_channel",
);
const { URL } = core.loadExtScript("ext:deno_node/url.ts");
const { getOptionValue } = core.loadExtScript(
  "ext:deno_node/internal/options.ts",
);
const {
  ERR_INVALID_URL,
  ERR_OUT_OF_RANGE,
} = core.loadExtScript("ext:deno_node/internal/errors.ts");
const { isUint8Array } = core.loadExtScript(
  "ext:deno_node/internal/util/types.ts",
);
const { URLPrototype } = core.loadExtScript("ext:deno_web/00_url.js");

const {
  Error,
  FunctionPrototypeCall,
  NumberIsInteger,
  ObjectDefineProperty,
  Promise,
  ObjectDefineProperties,
  ObjectGetOwnPropertyDescriptor,
  ObjectPrototypeIsPrototypeOf,
  ObjectSetPrototypeOf,
  Proxy,
  ReflectConstruct,
  SafeSet,
  SafeWeakMap,
  StringPrototypeIncludes,
  SymbolDispose,
  SymbolFor,
  TypeError,
} = primordials;

// Keep in sync with LIMIT_MAPPING in ext/node_sqlite/database.rs.
const LIMIT_NAMES = [
  "length",
  "sqlLength",
  "column",
  "exprDepth",
  "compoundSelect",
  "vdbeOp",
  "functionArg",
  "attach",
  "likePatternLength",
  "variableNumber",
  "triggerDepth",
];

const LIMIT_NAMES_SET = new SafeSet(LIMIT_NAMES);

const nativeLimitsGetter = ObjectGetOwnPropertyDescriptor(
  DatabaseSyncOp.prototype,
  "limits",
).get;

function createLimitsProxy(nativeLimits) {
  return new Proxy(nativeLimits, {
    get(target, prop, _receiver) {
      if (typeof prop !== "string" || !LIMIT_NAMES_SET.has(prop)) {
        return undefined;
      }
      return target[prop];
    },
    set(target, prop, value, _receiver) {
      if (typeof prop !== "string" || !LIMIT_NAMES_SET.has(prop)) {
        return false;
      }

      target[prop] = value;
      return true;
    },
    has(_target, prop) {
      return typeof prop === "string" &&
        LIMIT_NAMES_SET.has(prop);
    },
    ownKeys(_target) {
      return LIMIT_NAMES;
    },
    getOwnPropertyDescriptor(target, prop) {
      if (typeof prop !== "string" || !LIMIT_NAMES_SET.has(prop)) {
        return undefined;
      }

      return {
        value: target[prop],
        writable: true,
        enumerable: true,
        configurable: true,
      };
    },
  });
}

class ConstructCallRequiredError extends TypeError {
  code;
  constructor() {
    super("Cannot call constructor without `new`");
    this.code = "ERR_CONSTRUCT_CALL_REQUIRED";
  }
}

class InvalidArgTypeError extends TypeError {
  code;
  constructor(message) {
    super(message);
    this.code = "ERR_INVALID_ARG_TYPE";
  }
}

class InvalidURLSchemeError extends TypeError {
  code;
  constructor() {
    super("The URL must be of scheme file:");
    this.code = "ERR_INVALID_URL_SCHEME";
  }
}

class InvalidStateError extends Error {
  code;
  constructor(message) {
    super(message);
    this.code = "ERR_INVALID_STATE";
  }
}

const parsePath = (path) => {
  let parsedPath;
  if (typeof path === "string") {
    parsedPath = path;
  } else if (isUint8Array(path)) {
    const decoder = new TextDecoder("utf8");
    parsedPath = decoder.decode(path);
  } else if (ObjectPrototypeIsPrototypeOf(URLPrototype, path)) {
    if (path.protocol !== "file:") {
      throw new InvalidURLSchemeError();
    }
    parsedPath = path.href;
  } else if (
    typeof path === "object" && path !== null && typeof path.href === "string"
  ) {
    let url;
    try {
      url = new URL(path.href);
    } catch {
      throw new ERR_INVALID_URL(path.href);
    }
    if (url.protocol !== "file:") {
      throw new InvalidURLSchemeError();
    }
    parsedPath = url.href;
  }

  if (
    typeof parsedPath === "undefined" ||
    StringPrototypeIncludes(parsedPath, "\0")
  ) {
    throw new InvalidArgTypeError(
      'The "path" argument must be a string, Uint8Array, or URL without null bytes.',
    );
  }

  return parsedPath;
};

let _queryChannel;
function onQueryTrace(sql, duration, database) {
  _queryChannel ??= lazyDiagnosticsChannel().channel("sqlite.db.query");
  if (_queryChannel.hasSubscribers) {
    _queryChannel.publish({ sql, database, duration });
  }
}

// Using ES5 class allows custom error to be thrown
// when called without `new`.
function DatabaseSync(
  path,
  options,
) {
  if (new.target === undefined) {
    throw new ConstructCallRequiredError();
  }
  if (
    options?.allowExtension &&
    (getOptionValue("--permission") ||
      getOptionValue("--experimental-permission"))
  ) {
    const err = new Error(
      "Cannot load SQLite extensions when the permission model is enabled",
    );
    (err as Error & { code: string }).code = "ERR_LOAD_SQLITE_EXTENSION";
    throw err;
  }
  const db = ReflectConstruct(
    DatabaseSyncOp,
    [parsePath(path), options],
    new.target,
  );
  op_node_sqlite_set_query_trace(db, onQueryTrace);
  return db;
}
ObjectSetPrototypeOf(DatabaseSync.prototype, DatabaseSyncOp.prototype);
ObjectSetPrototypeOf(DatabaseSync, DatabaseSyncOp);

function validateBackupOptions(options) {
  if (options === undefined) {
    return;
  }
  if (typeof options !== "object" || options === null) {
    throw new InvalidArgTypeError(
      'The "options" argument must be an object.',
    );
  }
  if (options.rate !== undefined) {
    if (!NumberIsInteger(options.rate)) {
      throw new InvalidArgTypeError(
        'The "options.rate" argument must be an integer.',
      );
    }
    if (options.rate <= 0) {
      const err = new ERR_OUT_OF_RANGE("options.rate", "> 0", options.rate);
      err.message = 'The "options.rate" argument must be a positive integer.';
      throw err;
    }
  }
  if (options.source !== undefined && typeof options.source !== "string") {
    throw new InvalidArgTypeError(
      'The "options.source" argument must be a string.',
    );
  }
  if (options.target !== undefined && typeof options.target !== "string") {
    throw new InvalidArgTypeError(
      'The "options.target" argument must be a string.',
    );
  }
  if (
    options.progress !== undefined && typeof options.progress !== "function"
  ) {
    throw new InvalidArgTypeError(
      'The "options.progress" argument must be a function.',
    );
  }
}

// Argument validation happens synchronously (mirroring Node.js, where invalid
// arguments throw rather than reject), while the backup itself is performed by
// `backupExec` so that runtime failures reject the returned promise.
function backup(
  sourceDb,
  path,
  options,
) {
  if (!ObjectPrototypeIsPrototypeOf(DatabaseSync.prototype, sourceDb)) {
    throw new InvalidArgTypeError(
      'The "sourceDb" argument must be an instance of Database.',
    );
  }
  if (!sourceDb.isOpen) {
    throw new InvalidStateError("database is not open");
  }
  const parsedPath = parsePath(path);
  validateBackupOptions(options);

  return backupExec(sourceDb, parsedPath, options);
}

async function backupExec(sourceDb, parsedPath, options) {
  const job = op_node_database_backup_init(sourceDb, parsedPath, options);
  const progressFn = options?.progress;
  try {
    while (true) {
      const { 0: done, 1: busy, 2: totalPages, 3: remainingPages } =
        op_node_database_backup_step(job);
      if (progressFn !== undefined && remainingPages !== 0 && !busy) {
        progressFn({
          totalPages,
          remainingPages,
        });
      }
      if (done) {
        return totalPages;
      }
      await new Promise((resolve) => setTimeout(resolve, busy ? 10 : 0));
    }
  } finally {
    op_node_database_backup_finish(job);
  }
}
ObjectDefineProperty(backup, "length", {
  __proto__: null,
  value: 2,
  enumerable: false,
  configurable: true,
  writable: false,
});

const constants = {
  SQLITE_CHANGESET_OMIT: 0,
  SQLITE_CHANGESET_REPLACE: 1,
  SQLITE_CHANGESET_ABORT: 2,

  SQLITE_CHANGESET_DATA: 1,
  SQLITE_CHANGESET_NOTFOUND: 2,
  SQLITE_CHANGESET_CONFLICT: 3,
  SQLITE_CHANGESET_CONSTRAINT: 4,
  SQLITE_CHANGESET_FOREIGN_KEY: 5,

  SQLITE_OK: 0,
  SQLITE_DENY: 1,
  SQLITE_IGNORE: 2,
  SQLITE_CREATE_INDEX: 1,
  SQLITE_CREATE_TABLE: 2,
  SQLITE_CREATE_TEMP_INDEX: 3,
  SQLITE_CREATE_TEMP_TABLE: 4,
  SQLITE_CREATE_TEMP_TRIGGER: 5,
  SQLITE_CREATE_TEMP_VIEW: 6,
  SQLITE_CREATE_TRIGGER: 7,
  SQLITE_CREATE_VIEW: 8,
  SQLITE_DELETE: 9,
  SQLITE_DROP_INDEX: 10,
  SQLITE_DROP_TABLE: 11,
  SQLITE_DROP_TEMP_INDEX: 12,
  SQLITE_DROP_TEMP_TABLE: 13,
  SQLITE_DROP_TEMP_TRIGGER: 14,
  SQLITE_DROP_TEMP_VIEW: 15,
  SQLITE_DROP_TRIGGER: 16,
  SQLITE_DROP_VIEW: 17,
  SQLITE_INSERT: 18,
  SQLITE_PRAGMA: 19,
  SQLITE_READ: 20,
  SQLITE_SELECT: 21,
  SQLITE_TRANSACTION: 22,
  SQLITE_UPDATE: 23,
  SQLITE_ATTACH: 24,
  SQLITE_DETACH: 25,
  SQLITE_ALTER_TABLE: 26,
  SQLITE_REINDEX: 27,
  SQLITE_ANALYZE: 28,
  SQLITE_CREATE_VTABLE: 29,
  SQLITE_DROP_VTABLE: 30,
  SQLITE_FUNCTION: 31,
  SQLITE_SAVEPOINT: 32,
  SQLITE_COPY: 0,
  SQLITE_RECURSIVE: 33,
};

const sqliteTypeSymbol = SymbolFor("sqlite-type");
const limitsCache = new SafeWeakMap();

ObjectDefineProperties(DatabaseSync.prototype, {
  [sqliteTypeSymbol]: {
    __proto__: null,
    value: "node:sqlite",
    enumerable: false,
    configurable: true,
  },
  [SymbolDispose]: {
    __proto__: null,
    value: function () {
      try {
        this.close();
      } catch {
        // Ignore errors.
      }
    },
    enumerable: true,
    configurable: true,
    writable: true,
  },
  limits: {
    __proto__: null,
    get() {
      let cached = limitsCache.get(this);
      if (cached === undefined) {
        const nativeLimits = FunctionPrototypeCall(nativeLimitsGetter, this);
        cached = createLimitsProxy(nativeLimits);
        limitsCache.set(this, cached);
      }
      return cached;
    },
    enumerable: true,
    configurable: true,
  },
});

ObjectDefineProperties(Session.prototype, {
  [SymbolDispose]: {
    __proto__: null,
    value: function () {
      try {
        this.close();
      } catch (err) {
        if (
          err?.message === "session is not open" ||
          err?.message === "database is not open"
        ) {
          return;
        }
        throw err;
      }
    },
    enumerable: true,
    configurable: true,
    writable: true,
  },
});

ObjectDefineProperties(StatementSync.prototype, {
  [SymbolDispose]: {
    __proto__: null,
    value: function () {
      try {
        this.close();
      } catch (err) {
        if (
          err?.code === "ERR_INVALID_STATE" &&
          err?.message === "statement has been finalized"
        ) {
          return;
        }
        throw err;
      }
    },
    enumerable: true,
    configurable: true,
    writable: true,
  },
});

return {
  backup,
  constants,
  Database: DatabaseSync,
  DatabaseSync,
  Statement: StatementSync,
  StatementSync,
};
})();
