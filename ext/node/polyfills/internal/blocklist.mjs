// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Joyent and Node contributors. All rights reserved. MIT license.
(function () {
const { core, primordials } = __bootstrap;
const {
  op_blocklist_add_address,
  op_blocklist_add_range,
  op_blocklist_add_subnet,
  op_blocklist_check,
  op_blocklist_new,
  op_socket_address_get_serialization,
  op_socket_address_parse,
} = core.ops;

const {
  validateArray,
  validateInt32,
  validateObject,
  validatePort,
  validateString,
  validateUint32,
} = core.loadExtScript("ext:deno_node/internal/validators.mjs");
const {
  ERR_INVALID_ADDRESS,
  ERR_INVALID_ARG_TYPE,
  ERR_INVALID_ARG_VALUE,
} = core.loadExtScript("ext:deno_node/internal/errors.ts");
const { customInspectSymbol, kEmptyObject } = core.loadExtScript(
  "ext:deno_node/internal/util.mjs",
);
const { inspect } = core.loadExtScript(
  "ext:deno_node/internal/util/inspect.mjs",
);
const { isIP, isIPv6 } = core.loadExtScript(
  "ext:deno_node/internal/net.ts",
);

const {
  ArrayIsArray,
  ArrayPrototypeIncludes,
  ArrayPrototypeIndexOf,
  ArrayPrototypePush,
  ArrayPrototypeSplice,
  ArrayPrototypeUnshift,
  JSONParse,
  NumberIsNaN,
  NumberParseInt,
  ObjectDefineProperties,
  ObjectFreeze,
  RegExpPrototypeExec,
  SafeArrayIterator,
  SafeRegExp,
  StringPrototypeEndsWith,
  StringPrototypeIncludes,
  StringPrototypeIndexOf,
  StringPrototypeLastIndexOf,
  StringPrototypeSlice,
  StringPrototypeStartsWith,
  StringPrototypeToLowerCase,
  Symbol,
} = primordials;

const kIPv4SubnetRe = new SafeRegExp(
  "Subnet: IPv4 (\\d{1,3}(?:\\.\\d{1,3}){3})\\/(\\d{1,2})",
);
const kIPv4AddressRe = new SafeRegExp(
  "Address: IPv4 (\\d{1,3}(?:\\.\\d{1,3}){3})",
);
const kIPv4RangeRe = new SafeRegExp(
  "Range: IPv4 (\\d{1,3}(?:\\.\\d{1,3}){3})-(\\d{1,3}(?:\\.\\d{1,3}){3})",
);
const kIPv6SubnetRe = new SafeRegExp(
  "Subnet: IPv6 ([0-9a-fA-F:.]{1,45})\\/([0-9]{1,3})",
  "i",
);
const kIPv6AddressRe = new SafeRegExp(
  "Address: IPv6 ([0-9a-fA-F:.]{1,45})",
  "i",
);
const kIPv6RangeRe = new SafeRegExp(
  "Range: IPv6 ([0-9a-fA-F:.]{1,45})-([0-9a-fA-F:.]{1,45})",
  "i",
);

const internalBlockList = Symbol("blocklist");
const kRules = Symbol("rules");
const kRuleEntries = Symbol("ruleEntries");

function parseCIDR(cidr) {
  validateString(cidr, "cidr");
  const slash = StringPrototypeLastIndexOf(cidr, "/");
  if (slash === -1) {
    throw new ERR_INVALID_ARG_VALUE(
      "cidr",
      cidr,
      'must contain a prefix length (e.g. "10.0.0.0/8")',
    );
  }
  const address = StringPrototypeSlice(cidr, 0, slash);
  const prefixStr = StringPrototypeSlice(cidr, slash + 1);
  const prefix = NumberParseInt(prefixStr, 10);
  if (NumberIsNaN(prefix) || `${prefix}` !== prefixStr) {
    throw new ERR_INVALID_ARG_VALUE(
      "cidr",
      cidr,
      "prefix length must be a valid integer",
    );
  }
  const family = StringPrototypeIncludes(address, ":") ? "ipv6" : "ipv4";
  return { address, prefix, family };
}

function formatFamily(family) {
  return family === "ipv6" ? "IPv6" : "IPv4";
}

class BlockList {
  static PRIVATE_RANGES = ObjectFreeze([
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "127.0.0.0/8",
    "::1/128",
    "169.254.0.0/16",
    "fe80::/10",
    "fc00::/7",
  ]);

  constructor() {
    this[internalBlockList] = op_blocklist_new();
    this[kRules] = [];
    this[kRuleEntries] = [];
  }

  static isBlockList(value) {
    return value?.[internalBlockList] !== undefined;
  }

  #rebuildHandle() {
    const handle = op_blocklist_new();
    const entries = this[kRuleEntries];
    for (let i = entries.length - 1; i >= 0; i--) {
      const e = entries[i];
      if (e.kind === "address") {
        op_blocklist_add_address(handle, e.address);
      } else if (e.kind === "range") {
        op_blocklist_add_range(handle, e.start, e.end);
      } else if (e.kind === "subnet") {
        op_blocklist_add_subnet(handle, e.network, e.prefix);
      }
    }
    this[internalBlockList] = handle;
  }

  [customInspectSymbol](depth, options) {
    if (depth < 0) {
      return this;
    }

    const opts = {
      ...options,
      depth: options.depth == null ? null : options.depth - 1,
    };

    return `BlockList ${
      inspect({
        rules: this[kRules],
      }, opts)
    }`;
  }

  addAddress(address, family = "ipv4") {
    let sa;
    if (!SocketAddress.isSocketAddress(address)) {
      validateString(address, "address");
      validateString(family, "family");
      sa = new SocketAddress({
        address,
        family,
      });
    } else {
      sa = address;
    }
    const normAddr = sa.address;
    const normFamily = sa.family;
    const rule = `Address: ${formatFamily(normFamily)} ${normAddr}`;
    if (ArrayPrototypeIncludes(this[kRules], rule)) {
      return;
    }
    op_blocklist_add_address(this[internalBlockList], normAddr);
    ArrayPrototypeUnshift(this[kRules], rule);
    ArrayPrototypeUnshift(this[kRuleEntries], {
      kind: "address",
      address: normAddr,
      family: normFamily,
    });
  }

  addAddresses(addresses, family = "ipv4") {
    validateArray(addresses, "addresses");
    validateString(family, "family");
    const parsed = [];
    for (let i = 0; i < addresses.length; i++) {
      let address = addresses[i];
      if (!SocketAddress.isSocketAddress(address)) {
        validateString(address, `addresses[${i}]`);
        address = new SocketAddress({ address, family });
      }
      ArrayPrototypePush(parsed, address);
    }
    for (let i = 0; i < parsed.length; i++) {
      this.addAddress(parsed[i]);
    }
  }

  clear() {
    this[internalBlockList] = op_blocklist_new();
    this[kRules] = [];
    this[kRuleEntries] = [];
  }

  addRange(start, end, family = "ipv4") {
    let startSa;
    if (!SocketAddress.isSocketAddress(start)) {
      validateString(start, "start");
      validateString(family, "family");
      startSa = new SocketAddress({
        address: start,
        family,
      });
    } else {
      startSa = start;
    }
    let endSa;
    if (!SocketAddress.isSocketAddress(end)) {
      validateString(end, "end");
      validateString(family, "family");
      endSa = new SocketAddress({
        address: end,
        family: startSa.family,
      });
    } else {
      endSa = end;
    }
    const ret = op_blocklist_add_range(
      this[internalBlockList],
      startSa.address,
      endSa.address,
    );
    if (ret === false) {
      throw new ERR_INVALID_ARG_VALUE(
        "start",
        startSa.address,
        "must come before end",
      );
    }
    const rule = `Range: ${
      formatFamily(startSa.family)
    } ${startSa.address}-${endSa.address}`;
    ArrayPrototypeUnshift(this[kRules], rule);
    ArrayPrototypeUnshift(this[kRuleEntries], {
      kind: "range",
      start: startSa.address,
      end: endSa.address,
      family: startSa.family,
    });
  }

  addSubnet(network, prefix, family = "ipv4") {
    let netSa;
    if (!SocketAddress.isSocketAddress(network)) {
      validateString(network, "network");
      validateString(family, "family");
      netSa = new SocketAddress({
        address: network,
        family,
      });
    } else {
      netSa = network;
    }
    const normFamily = netSa.family;
    switch (normFamily) {
      case "ipv4":
        validateInt32(prefix, "prefix", 0, 32);
        break;
      case "ipv6":
        validateInt32(prefix, "prefix", 0, 128);
        break;
    }
    prefix += 0;
    op_blocklist_add_subnet(this[internalBlockList], netSa.address, prefix);
    const rule = `Subnet: ${
      formatFamily(normFamily)
    } ${netSa.address}/${prefix}`;
    ArrayPrototypeUnshift(this[kRules], rule);
    ArrayPrototypeUnshift(this[kRuleEntries], {
      kind: "subnet",
      network: netSa.address,
      prefix,
      family: normFamily,
    });
  }

  addCIDR(cidr) {
    const { address, prefix, family } = parseCIDR(cidr);
    this.addSubnet(address, prefix, family);
  }

  addCIDRs(cidrs) {
    validateArray(cidrs, "cidrs");
    const parsed = [];
    for (let i = 0; i < cidrs.length; i++) {
      validateString(cidrs[i], `cidrs[${i}]`);
      const info = parseCIDR(cidrs[i]);
      const sa = new SocketAddress({
        address: info.address,
        family: info.family,
      });
      if (sa.family === "ipv4") {
        validateInt32(info.prefix, "prefix", 0, 32);
      } else {
        validateInt32(info.prefix, "prefix", 0, 128);
      }
      ArrayPrototypePush(parsed, { sa, prefix: info.prefix });
    }
    for (let i = 0; i < parsed.length; i++) {
      this.addSubnet(parsed[i].sa, parsed[i].prefix);
    }
  }

  removeAddress(address, family = "ipv4") {
    let sa;
    if (!SocketAddress.isSocketAddress(address)) {
      validateString(address, "address");
      validateString(family, "family");
      sa = new SocketAddress({ address, family });
    } else {
      sa = address;
    }
    const rule = `Address: ${formatFamily(sa.family)} ${sa.address}`;
    const idx = ArrayPrototypeIndexOf(this[kRules], rule);
    if (idx === -1) return;
    ArrayPrototypeSplice(this[kRules], idx, 1);
    ArrayPrototypeSplice(this[kRuleEntries], idx, 1);
    this.#rebuildHandle();
  }

  removeRange(start, end, family = "ipv4") {
    let startSa;
    if (!SocketAddress.isSocketAddress(start)) {
      validateString(start, "start");
      validateString(family, "family");
      startSa = new SocketAddress({ address: start, family });
    } else {
      startSa = start;
    }
    let endSa;
    if (!SocketAddress.isSocketAddress(end)) {
      validateString(end, "end");
      validateString(family, "family");
      endSa = new SocketAddress({ address: end, family: startSa.family });
    } else {
      endSa = end;
    }
    const rule = `Range: ${
      formatFamily(startSa.family)
    } ${startSa.address}-${endSa.address}`;
    const idx = ArrayPrototypeIndexOf(this[kRules], rule);
    if (idx === -1) return;
    ArrayPrototypeSplice(this[kRules], idx, 1);
    ArrayPrototypeSplice(this[kRuleEntries], idx, 1);
    this.#rebuildHandle();
  }

  removeSubnet(network, prefix, family = "ipv4") {
    let netSa;
    if (!SocketAddress.isSocketAddress(network)) {
      validateString(network, "network");
      validateString(family, "family");
      netSa = new SocketAddress({ address: network, family });
    } else {
      netSa = network;
    }
    switch (netSa.family) {
      case "ipv4":
        validateInt32(prefix, "prefix", 0, 32);
        break;
      case "ipv6":
        validateInt32(prefix, "prefix", 0, 128);
        break;
    }
    prefix += 0;
    const rule = `Subnet: ${
      formatFamily(netSa.family)
    } ${netSa.address}/${prefix}`;
    const idx = ArrayPrototypeIndexOf(this[kRules], rule);
    if (idx === -1) return;
    ArrayPrototypeSplice(this[kRules], idx, 1);
    ArrayPrototypeSplice(this[kRuleEntries], idx, 1);
    this.#rebuildHandle();
  }

  removeCIDR(cidr) {
    const { address, prefix, family } = parseCIDR(cidr);
    this.removeSubnet(address, prefix, family);
  }

  check(address, family = "ipv4") {
    if (!SocketAddress.isSocketAddress(address)) {
      validateString(address, "address");
      validateString(family, "family");
      const lowerFamily = StringPrototypeToLowerCase(family);
      let checkAddr = address;
      if (lowerFamily === "ipv6") {
        const pct = StringPrototypeIndexOf(checkAddr, "%");
        if (pct !== -1) {
          checkAddr = StringPrototypeSlice(checkAddr, 0, pct);
        }
      }
      try {
        const sa = new SocketAddress({
          address: checkAddr,
          family: lowerFamily,
        });
        address = sa.address;
        family = sa.family;
      } catch {
        // Ignore the error. If it's not a valid address, return false.
        return false;
      }
    } else {
      family = address.family;
      address = address.address;
    }
    try {
      return op_blocklist_check(this[internalBlockList], address, family);
    } catch (_) {
      // Node API expects false as return value if the address is invalid.
      // Example: `blocklist.check("1.1.1.1", "ipv6")` should return false.
      return false;
    }
  }

  get rules() {
    return this[kRules];
  }

  get size() {
    return this[kRules].length;
  }

  toJSON() {
    return this[kRules];
  }

  fromJSON(data) {
    if (ArrayIsArray(data)) {
      for (const n of new SafeArrayIterator(data)) {
        if (typeof n !== "string") {
          throw new ERR_INVALID_ARG_TYPE("data", ["string", "string[]"], data);
        }
      }
    } else if (typeof data !== "string") {
      throw new ERR_INVALID_ARG_TYPE("data", ["string", "string[]"], data);
    } else {
      data = JSONParse(data);
      if (!ArrayIsArray(data)) {
        throw new ERR_INVALID_ARG_TYPE("data", ["string", "string[]"], data);
      }
      for (const n of new SafeArrayIterator(data)) {
        if (typeof n !== "string") {
          throw new ERR_INVALID_ARG_TYPE("data", ["string", "string[]"], data);
        }
      }
    }
    parseIPInfo(this, data);
  }
}

function parseIPInfo(self, data) {
  for (const item of new SafeArrayIterator(data)) {
    if (StringPrototypeIncludes(item, "IPv4")) {
      const subnetMatch = RegExpPrototypeExec(kIPv4SubnetRe, item);
      if (subnetMatch) {
        self.addSubnet(subnetMatch[1], NumberParseInt(subnetMatch[2]));
        continue;
      }
      const addressMatch = RegExpPrototypeExec(kIPv4AddressRe, item);
      if (addressMatch) {
        self.addAddress(addressMatch[1]);
        continue;
      }
      const rangeMatch = RegExpPrototypeExec(kIPv4RangeRe, item);
      if (rangeMatch) {
        self.addRange(rangeMatch[1], rangeMatch[2]);
        continue;
      }
    }
    if (StringPrototypeIncludes(item, "IPv6")) {
      const ipv6SubnetMatch = RegExpPrototypeExec(kIPv6SubnetRe, item);
      if (ipv6SubnetMatch) {
        self.addSubnet(
          ipv6SubnetMatch[1],
          NumberParseInt(ipv6SubnetMatch[2]),
          "ipv6",
        );
        continue;
      }
      const ipv6AddressMatch = RegExpPrototypeExec(kIPv6AddressRe, item);
      if (ipv6AddressMatch) {
        self.addAddress(ipv6AddressMatch[1], "ipv6");
        continue;
      }
      const ipv6RangeMatch = RegExpPrototypeExec(kIPv6RangeRe, item);
      if (ipv6RangeMatch) {
        self.addRange(ipv6RangeMatch[1], ipv6RangeMatch[2], "ipv6");
        continue;
      }
    }
  }
}

const kDetail = Symbol("kDetail");

class SocketAddress {
  static isSocketAddress(value) {
    if (value === null || typeof value !== "object") {
      return false;
    }
    if (value[kDetail] !== undefined) {
      return true;
    }
    // After a structured clone (e.g. postMessage), the symbol-keyed marker is
    // lost. Fall back to a duck-type check on the cloned data shape.
    return typeof value.address === "string" &&
      typeof value.port === "number" &&
      (value.family === "ipv4" || value.family === "ipv6") &&
      typeof value.flowlabel === "number";
  }

  static parse(input) {
    validateString(input, "input");
    let url;
    try {
      url = new URL(`http://${input}`);
    } catch {
      return undefined;
    }
    const hostname = url.hostname;
    const portStr = url.port;
    const port = portStr === "" ? 0 : NumberParseInt(portStr, 10);
    if (isIP(hostname) === 4) {
      return new SocketAddress({ address: hostname, port });
    }
    if (
      StringPrototypeStartsWith(hostname, "[") &&
      StringPrototypeEndsWith(hostname, "]")
    ) {
      const addr = StringPrototypeSlice(hostname, 1, -1);
      if (isIPv6(addr)) {
        return new SocketAddress({ address: addr, family: "ipv6", port });
      }
    }
    return undefined;
  }

  constructor(options = kEmptyObject) {
    validateObject(options, "options");
    let { family = "ipv4" } = options;
    const {
      address = (family === "ipv4" ? "127.0.0.1" : "::"),
      port = 0,
      flowlabel = 0,
    } = options;

    if (typeof family === "string") {
      // deno-lint-ignore deno-internal/prefer-primordials
      family = family.toLowerCase();
    }
    switch (family) {
      case "ipv4":
        break;
      case "ipv6":
        break;
      default:
        throw new ERR_INVALID_ARG_VALUE("options.family", options.family);
    }

    validateString(address, "options.address");
    validatePort(port, "options.port");
    validateUint32(flowlabel, "options.flowlabel", false);

    let normalizedAddress = address;
    let normalizedFamily = family;
    let useInput;
    try {
      useInput = op_socket_address_parse(
        address,
        port,
        family,
      );
    } catch {
      throw new ERR_INVALID_ADDRESS();
    }
    if (!useInput) {
      const { 0: address_, 1: family_ } = op_socket_address_get_serialization();
      normalizedAddress = address_;
      normalizedFamily = family_;
    }

    this[kDetail] = {
      address: normalizedAddress,
      port,
      family: normalizedFamily,
      flowlabel,
    };

    // Expose the data as own enumerable string-keyed properties so that the
    // instance survives structured clone (e.g. postMessage): symbol-keyed
    // properties are not preserved by HTML structured clone.
    ObjectDefineProperties(this, {
      address: {
        __proto__: null,
        value: normalizedAddress,
        enumerable: true,
        writable: false,
        configurable: false,
      },
      port: {
        __proto__: null,
        value: port,
        enumerable: true,
        writable: false,
        configurable: false,
      },
      family: {
        __proto__: null,
        value: normalizedFamily,
        enumerable: true,
        writable: false,
        configurable: false,
      },
      flowlabel: {
        __proto__: null,
        value: flowlabel,
        enumerable: true,
        writable: false,
        configurable: false,
      },
    });
  }

  toJSON() {
    return {
      address: this.address,
      port: this.port,
      family: this.family,
      flowlabel: this.flowlabel,
    };
  }
}

return {
  BlockList,
  SocketAddress,
};
})();
