// @vitest-environment happy-dom

import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { en } from "../../i18n/catalog/en";
import type { MapCheck } from "../../ipc/native";
import { failOnConsoleError } from "../../testing/consoleGuard";
import { MapCheckRow } from "./MapCheckRow";

const { mapCheck, mapCheckStart, mapCheckStop, mapCheckPlay, shareMapCheck } = vi.hoisted(() => ({
  mapCheck: vi.fn(),
  mapCheckStart: vi.fn(),
  mapCheckStop: vi.fn(),
  mapCheckPlay: vi.fn(),
  shareMapCheck: vi.fn(),
}));
vi.mock("../../ipc/client");
vi.mock("../../ipc/native", () => ({
  native: { mapCheck, mapCheckStart, mapCheckStop, mapCheckPlay, shareMapCheck },
}));

failOnConsoleError();
afterEach(() => vi.resetAllMocks());

const MAP = "neroxis_map_generator_1.22.2_aaaaaaaaaaacc_baiae";
const check = (state: Partial<MapCheck>): MapCheck => ({
  available: true,
  running: false,
  checked: 0,
  total: 51,
  same: 0,
  differ: 0,
  memory: 0,
  failed: 0,
  current: null,
  problem: null,
  kept: null,
  playing: false,
  play: null,
  ...state,
});

describe("the map generator's check", () => {
  it("is not shown in a build without it", async () => {
    mapCheck.mockResolvedValue(check({ available: false }));
    const { container } = render(<MapCheckRow />);
    await vi.waitFor(() => expect(mapCheck).toHaveBeenCalled());
    expect(container.textContent).toBe("");
  });

  it("starts when asked", async () => {
    mapCheck.mockResolvedValue(check({}));
    mapCheckStart.mockResolvedValue(undefined);
    const user = userEvent.setup();
    render(<MapCheckRow />);
    await user.click(await screen.findByRole("button", { name: en["settings.diagnostics.mapCheck.start"] }));
    expect(mapCheckStart).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("button", { name: en["settings.diagnostics.mapCheck.share"] })).toBeNull();
  });

  it("says how far it is and which map it makes, and stops when asked", async () => {
    mapCheck.mockResolvedValue(check({ running: true, checked: 12, same: 11, memory: 1, current: MAP }));
    mapCheckStop.mockResolvedValue(undefined);
    const user = userEvent.setup();
    render(<MapCheckRow />);
    const status = await screen.findByRole("status");
    expect(status.textContent).toContain("12 of 51 maps: 11 the same, 0 differ, 1 too little memory, 0 failed");
    expect(status.textContent).toContain(`Now: ${MAP}`);
    await user.click(screen.getByRole("button", { name: en["settings.diagnostics.mapCheck.stop"] }));
    expect(mapCheckStop).toHaveBeenCalledTimes(1);
  });

  it("shares what it found once it has ended", async () => {
    mapCheck.mockResolvedValue(check({ checked: 51, same: 49, memory: 2 }));
    shareMapCheck.mockResolvedValue(undefined);
    const user = userEvent.setup();
    render(<MapCheckRow />);
    await user.click(await screen.findByRole("button", { name: en["settings.diagnostics.mapCheck.share"] }));
    expect(shareMapCheck).toHaveBeenCalledWith(en["settings.diagnostics.mapCheck.shareTitle"]);
  });

  it("plays the map it kept in the game app, and says how that went", async () => {
    mapCheck.mockResolvedValue(check({ checked: 51, same: 51, kept: MAP }));
    mapCheckPlay.mockResolvedValue(undefined);
    const user = userEvent.setup();
    const { unmount } = render(<MapCheckRow />);
    await user.click(await screen.findByRole("button", { name: en["settings.diagnostics.mapCheck.play"] }));
    expect(mapCheckPlay).toHaveBeenCalledTimes(1);
    unmount();
    mapCheck.mockResolvedValue(check({ checked: 51, same: 51, kept: MAP, play: `${MAP}: the game ended (Quit)` }));
    render(<MapCheckRow />);
    expect(await screen.findByText(`${MAP}: the game ended (Quit)`)).toBeTruthy();
  });

  it("offers no play before it kept a map", async () => {
    mapCheck.mockResolvedValue(check({ checked: 3, memory: 3 }));
    render(<MapCheckRow />);
    await screen.findByRole("button", { name: en["settings.diagnostics.mapCheck.share"] });
    expect(screen.queryByRole("button", { name: en["settings.diagnostics.mapCheck.play"] })).toBeNull();
  });

  it("says why it could not go on", async () => {
    mapCheck.mockResolvedValue(check({ checked: 1, failed: 1, problem: "the corpus is empty" }));
    render(<MapCheckRow />);
    expect(await screen.findByText(/the corpus is empty/)).toBeTruthy();
  });
});
