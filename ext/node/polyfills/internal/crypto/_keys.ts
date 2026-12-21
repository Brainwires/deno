// Copyright 2018-2026 the Deno authors. MIT license.

// This file is here because to break a circular dependency between streams and
// crypto.

(function () {
const { core, primordials } = __bootstrap;
const {
  SafeWeakMap,
  Symbol,
  WeakMapPrototypeGet,
  WeakMapPrototypeHas,
  WeakMapPrototypeSet,
} = primordials;

const kKeyType = Symbol("kKeyType");
const keyObjectSlots = new SafeWeakMap();

function setKeyObjectSlot(obj, type, handle) {
  WeakMapPrototypeSet(keyObjectSlots, obj, {
    __proto__: null,
    type,
    handle,
  });
}

function getKeyObjectSlot(obj) {
  if (typeof obj !== "object" || obj === null) {
    return undefined;
  }
  return WeakMapPrototypeGet(keyObjectSlots, obj);
}

function getKeyObjectHandleRaw(obj) {
  const slot = getKeyObjectSlot(obj);
  return slot !== undefined ? slot.handle : undefined;
}

function getKeyObjectType(obj) {
  const slot = getKeyObjectSlot(obj);
  return slot !== undefined ? slot.type : undefined;
}

function isKeyObject(obj) {
  return typeof obj === "object" && obj !== null &&
    WeakMapPrototypeHas(keyObjectSlots, obj);
}

let _isCryptoKey;
function isCryptoKey(obj) {
  if (typeof obj !== "object" || obj === null) {
    return false;
  }
  if (_isCryptoKey === undefined) {
    _isCryptoKey = core.loadExtScript("ext:deno_crypto/00_crypto.js")
      .isCryptoKey;
  }
  return _isCryptoKey(obj);
}

return {
  kKeyType,
  isKeyObject,
  isCryptoKey,
  setKeyObjectSlot,
  getKeyObjectSlot,
  getKeyObjectHandleRaw,
  getKeyObjectType,
};
})();
