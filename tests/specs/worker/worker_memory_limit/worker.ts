// "fixed": allocate about 16 MB (4 arrays of 1Mi small integers; 32 MB
// without pointer compression) and report it. "grow_on_message": allocate
// until the heap limit stops the worker. "grow_on_message_with_timer": the
// same with a timer still pending, so the worker has work left when stopped.
self.onmessage = (e: MessageEvent<string>) => {
  if (e.data === "grow_on_message_with_timer") setInterval(() => {}, 60_000);
  if (e.data === "fixed") {
    const chunks = [];
    for (let i = 0; i < 4; i++) chunks.push(new Array(1024 * 1024).fill(0));
    self.postMessage(`allocated ${chunks.length} chunks`);
  } else {
    const chunks = [];
    while (true) chunks.push(new Array(1024 * 1024).fill(0));
  }
};
