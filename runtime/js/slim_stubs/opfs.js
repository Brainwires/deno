// Copyright 2026 the Denext authors. MIT license.
(function () {
  const { primordials } = __bootstrap;
  const { Error } = primordials;
  function stub(name) {
    return function () {
      throw new Error(
        `${name} is not available in the slim standalone runtime. Recompile with --full-runtime to include optional extensions.`,
      );
    };
  }
  const opfsMod = {
    get storage() {
      throw new Error(
        "navigator.storage is not available in the slim standalone runtime. Recompile with --full-runtime to include optional extensions.",
      );
    },
    FileSystemDirectoryHandle: stub("FileSystemDirectoryHandle"),
    FileSystemFileHandle: stub("FileSystemFileHandle"),
    FileSystemHandle: stub("FileSystemHandle"),
    FileSystemWritableFileStream: stub("FileSystemWritableFileStream"),
    StorageManager: stub("StorageManager"),
  };
  return {
    opfs() {
      return opfsMod;
    },
  };
})();
