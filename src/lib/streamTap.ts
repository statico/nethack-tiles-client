import type { StreamItem } from "./protocol";

type Sink = (items: StreamItem[]) => void;

/**
 * Holds terminal stream items until the terminal attaches.
 *
 * The terminal mounts only after `session_connect` returns, but the session
 * starts to send at once. A local NetHack prints its rc-file errors and then
 * waits for a key, so lost bytes leave the window blank. The app listens for
 * the stream from startup and puts items here, so nothing is lost.
 */
export class StreamTap {
  private backlog: StreamItem[][] = [];
  private sink: Sink | null = null;

  push = (items: StreamItem[]) => {
    if (this.sink) this.sink(items);
    else this.backlog.push(items);
  };

  /** Delivers the backlog, then forwards new items. Returns a detach function. */
  attach(sink: Sink): () => void {
    const backlog = this.backlog;
    this.backlog = [];
    this.sink = sink;
    for (const items of backlog) sink(items);
    return () => {
      if (this.sink === sink) this.sink = null;
    };
  }

  /** Forgets items from an earlier session. Call before a new connect. */
  reset() {
    this.backlog = [];
  }
}

export const streamTap = new StreamTap();
