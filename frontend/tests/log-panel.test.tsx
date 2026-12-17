import type { ReactElement } from "react";
import { fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { LogPanel } from "@/features/logs/LogPanel";
import { Providers } from "@/components/providers";
import { MockApi } from "@/lib/ipc/mock-api";
import type { LogEntry } from "@/lib/ipc/types";

let scrollHeightValue = 0;
let clientHeightValue = 100;

const originalScrollHeight = Object.getOwnPropertyDescriptor(
  HTMLElement.prototype,
  "scrollHeight",
);
const originalClientHeight = Object.getOwnPropertyDescriptor(
  HTMLElement.prototype,
  "clientHeight",
);

function entry(seq: number, message = `line ${seq}`): LogEntry {
  return {
    seq,
    at: `2026-01-15T12:00:${String(seq % 60).padStart(2, "0")}.000Z`,
    level: "info",
    message,
  };
}

describe("LogPanel", () => {
  beforeEach(() => {
    scrollHeightValue = 0;
    clientHeightValue = 100;
    Object.defineProperty(HTMLElement.prototype, "scrollHeight", {
      configurable: true,
      get() {
        return scrollHeightValue;
      },
    });
    Object.defineProperty(HTMLElement.prototype, "clientHeight", {
      configurable: true,
      get() {
        return clientHeightValue;
      },
    });
  });

  afterEach(() => {
    if (originalScrollHeight) {
      Object.defineProperty(
        HTMLElement.prototype,
        "scrollHeight",
        originalScrollHeight,
      );
    } else {
      delete (HTMLElement.prototype as unknown as Record<string, unknown>)
        .scrollHeight;
    }
    if (originalClientHeight) {
      Object.defineProperty(
        HTMLElement.prototype,
        "clientHeight",
        originalClientHeight,
      );
    } else {
      delete (HTMLElement.prototype as unknown as Record<string, unknown>)
        .clientHeight;
    }
  });

  function panel(api: MockApi, ui: ReactElement) {
    return <Providers api={api}>{ui}</Providers>;
  }

  it("renders log messages and metadata as literal text and keeps a bounded buffer", () => {
    const xss = '<img src=x onerror="window.__log_xss=1"><script>window.__log_xss=2</script>';
    const entries = [
      entry(1, "first line"),
      entry(2, "second line"),
      entry(3, "third line"),
      entry(4, xss),
      entry(5, "fifth line"),
    ];
    scrollHeightValue = 300;
    const api = new MockApi();
    const { container } = render(
      panel(api, <LogPanel entries={entries} maxEntries={3} />),
    );

    expect(screen.getByText("third line")).toBeTruthy();
    expect(screen.getByText(xss).textContent).toBe(xss);
    expect(screen.getByText("fifth line")).toBeTruthy();
    expect(screen.queryByText("first line")).toBeNull();
    expect(screen.queryByText("second line")).toBeNull();
    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector("script")).toBeNull();
    expect(
      (window as unknown as Record<string, unknown>).__log_xss,
    ).toBeUndefined();
  });

  it("follows new lines while at the bottom", () => {
    scrollHeightValue = 300;
    const api = new MockApi();
    let entries = [entry(1), entry(2), entry(3)];
    const { rerender } = render(panel(api, <LogPanel entries={entries} />));
    const log = screen.getByRole("log");
    expect(log.scrollTop).toBe(200);

    entries = [...entries, entry(4), entry(5)];
    scrollHeightValue = 400;
    rerender(panel(api, <LogPanel entries={entries} />));
    expect(log.scrollTop).toBe(300);
    expect(screen.queryByRole("button", { name: /Jump to latest/ })).toBeNull();
  });

  it("suspends auto-scroll when the user scrolls up and shows Jump to latest with a count", () => {
    scrollHeightValue = 300;
    const api = new MockApi();
    let entries = [entry(1), entry(2), entry(3)];
    const { rerender } = render(panel(api, <LogPanel entries={entries} />));
    const log = screen.getByRole("log");
    expect(log.scrollTop).toBe(200);

    log.scrollTop = 60;
    fireEvent.scroll(log);

    entries = [...entries, entry(4), entry(5), entry(6)];
    scrollHeightValue = 450;
    rerender(panel(api, <LogPanel entries={entries} />));

    expect(log.scrollTop).toBe(60);
    const jump = screen.getByRole("button", {
      name: "Jump to latest (3 new lines)",
    });
    expect(jump).toBeTruthy();

    entries = [...entries, entry(7)];
    scrollHeightValue = 500;
    rerender(panel(api, <LogPanel entries={entries} />));
    expect(log.scrollTop).toBe(60);
    expect(
      screen.getByRole("button", { name: "Jump to latest (4 new lines)" }),
    ).toBeTruthy();

    fireEvent.click(
      screen.getByRole("button", { name: "Jump to latest (4 new lines)" }),
    );
    expect(log.scrollTop).toBe(400);
    expect(screen.queryByRole("button", { name: /Jump to latest/ })).toBeNull();
  });

  it("preserves the visible position when older log pages are prepended", () => {
    scrollHeightValue = 300;
    const api = new MockApi();
    let entries = [entry(10), entry(11), entry(12)];
    const { rerender } = render(panel(api, <LogPanel entries={entries} />));
    const log = screen.getByRole("log");

    log.scrollTop = 120;
    fireEvent.scroll(log);

    entries = [entry(7), entry(8), entry(9), ...entries];
    scrollHeightValue = 450;
    rerender(panel(api, <LogPanel entries={entries} />));

    expect(log.scrollTop).toBe(270);
    expect(screen.queryByText(/new line/)).toBeNull();
    expect(screen.getByText("line 7")).toBeTruthy();
  });

  it("retains and pages an explicitly loaded older page when entries exceed capacity", () => {
    scrollHeightValue = 120;
    const api = new MockApi();
    const newer = [entry(2), entry(3), entry(4), entry(5)];
    const { rerender } = render(
      panel(api, <LogPanel entries={newer} maxEntries={3} />),
    );
    expect(screen.getByText("line 3")).toBeTruthy();
    expect(screen.queryByText("line 2")).toBeNull();

    // Capacity + 1 live entries plus an explicitly loaded older page.
    rerender(
      panel(api, <LogPanel entries={[entry(1), ...newer]} maxEntries={3} />),
    );
    expect(screen.getByText("line 1")).toBeTruthy();
    expect(screen.getByText(/3 of 5 loaded lines/)).toBeTruthy();
    expect(
      screen.getByRole("button", { name: "Newer loaded" }),
    ).toBeTruthy();

    // Follow-tail is suspended while an older window is shown; a live line
    // arrives in the hidden tail and is counted instead of silently reset.
    rerender(
      panel(api, <LogPanel entries={[entry(1), ...newer, entry(6)]} maxEntries={3} />),
    );
    expect(
      screen.getByRole("button", { name: "Jump to latest (1 new line)" }),
    ).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Newer loaded" }));
    expect(screen.getByText("line 4")).toBeTruthy();
    expect(screen.getByText("line 6")).toBeTruthy();
    expect(screen.queryByText("line 1")).toBeNull();
    expect(
      screen.queryByRole("button", { name: "Newer loaded" }),
    ).toBeNull();
    expect(
      screen.getByRole("button", { name: "Older loaded" }),
    ).toBeTruthy();
    expect(screen.queryByRole("button", { name: /Jump to latest/ })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Older loaded" }));
    expect(screen.getByText("line 1")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Jump to latest" }));
    expect(screen.getByText("line 6")).toBeTruthy();
    expect(screen.queryByRole("button", { name: /Jump to latest/ })).toBeNull();
  });

  it("does not leave a latched scroll-to-top after consecutive older loads", () => {
    scrollHeightValue = 300;
    const api = new MockApi();
    const newest = [entry(2), entry(3), entry(4), entry(5)];
    const { rerender } = render(
      panel(api, <LogPanel entries={newest} maxEntries={3} />),
    );
    rerender(
      panel(api, <LogPanel entries={[entry(1), ...newest]} maxEntries={3} />),
    );
    expect(screen.getByText("line 1")).toBeTruthy();
    // Second older page while already at visibleStart 0: windowStart is
    // unchanged, so the scroll-to-top request must still be consumed.
    rerender(
      panel(
        api,
        <LogPanel entries={[entry(0), entry(1), ...newest]} maxEntries={3} />,
      ),
    );
    const log = screen.getByRole("log");
    expect(log.scrollTop).toBe(0);

    fireEvent.click(screen.getByRole("button", { name: /Jump to latest/ }));
    expect(log.scrollTop).toBe(200);
    expect(screen.getByText("line 5")).toBeTruthy();
    expect(screen.queryByRole("button", { name: /Jump to latest/ })).toBeNull();
  });

  it("loads older pages through the Load older control", () => {
    const onLoadOlder = vi.fn();
    scrollHeightValue = 300;
    const api = new MockApi();
    const { rerender } = render(
      panel(
        api,
        <LogPanel
          entries={[entry(3), entry(4), entry(5)]}
          hasOlder
          onLoadOlder={onLoadOlder}
        />,
      ),
    );
    const loadOlder = screen.getByRole("button", { name: "Load older" });
    fireEvent.click(loadOlder);
    expect(onLoadOlder).toHaveBeenCalledTimes(1);

    rerender(
      panel(
        api,
        <LogPanel
          entries={[entry(3), entry(4), entry(5)]}
          hasOlder
          loadingOlder
          onLoadOlder={onLoadOlder}
        />,
      ),
    );
    expect(
      (screen.getByRole("button", { name: "Load older" }) as HTMLButtonElement)
        .disabled,
    ).toBe(true);
  });
});
