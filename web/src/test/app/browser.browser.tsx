import { describe, expect, it } from "vitest";
import { page, userEvent } from "vitest/browser";
import type { ZoneSnapshot } from "@/api/types";
import type { AppSection } from "@/components/Sidebar";
import { SECTION_LABELS, SECTION_PATHS } from "@/routes";
import { album, mountApp, zone } from "../appHarness";

// Accessible names include shortcut hints (e.g. "Search⌘K"), so match by prefix.
const navLink = (name: string) => page.getByRole("navigation", { name: "Main navigation" })
  .getByRole("link", { name: new RegExp(`^${name}`) });
// Settings lives in the sidebar brand header, not the nav list.
const settingsLink = () => page.getByRole("link", { name: "Settings", exact: true });

describe("Home", () => {
  it("keeps Recently Added usable when the Recently Played section fails", async () => {
    await mountApp("/", { historyUnavailable: true });
    const recent = page.getByRole("region", { name: "Recently Added" });
    await expect.element(recent.getByRole("button", { name: "Play Suite", exact: true })).toBeVisible();
    await expect.element(page.getByRole("alert")).toHaveTextContent("Recently Played: history unavailable");
  });

  it("refreshes the server's Recently Played albums when history changes", async () => {
    const app = await mountApp();
    const recent = page.getByRole("region", { name: "Recently", exact: true });
    await expect.element(recent.getByRole("button", { name: "Play Suite", exact: true })).toBeVisible();
    expect(app.requests.some(r => r.path === "/api/v2/library/history")).toBe(false);
    app.historyUpdated([album({ id: "local:encore", title: "Encore" })]);
    await expect.element(recent.getByRole("button", { name: "Play Encore", exact: true })).toBeVisible();
  });
});

describe("application shell navigation", () => {
  it("marks the active section and navigates every sidebar destination", async () => {
    const app = await mountApp();
    await expect.element(navLink("Home")).toHaveAttribute("aria-current", "page");
    for (const [section, path] of Object.entries(SECTION_PATHS) as Array<[AppSection, string]>) {
      const label = SECTION_LABELS[section];
      const link = section === "settings" ? settingsLink() : navLink(label);
      await userEvent.click(link);
      await app.vi.waitFor(() => expect(new URL(window.location.href).pathname).toBe(path));
      await app.vi.waitFor(() => {
        expect(link.element().getAttribute("aria-current")).toBe("page");
      });
    }
  });

  it("redirects unknown routes home and legacy Qobuz tab links forward", async () => {
    const app = await mountApp("/does-not-exist");
    await app.vi.waitFor(() => expect(new URL(window.location.href).pathname).toBe("/"));
    await expect.element(page.getByRole("heading", { name: "Home", exact: true })).toBeVisible();
    await app.navigate("/?tab=qobuz", "/qobuz");
  });

  it("focuses search through the global keyboard shortcut and searches the library", async () => {
    const app = await mountApp();
    await app.userEvent.keyboard("{Slash}");
    await app.vi.waitFor(() => expect(new URL(window.location.href).pathname).toBe("/search"));
    const searchInput = page.getByPlaceholder("What do you want to listen to?");
    await expect.element(searchInput).toBeVisible();
    await searchInput.fill("Fina");
    await app.vi.waitFor(() => expect(app.requests.some(r =>
      r.method === "GET" && r.path === "/api/v2/search")).toBe(true));
    await expect.element(page.getByText("Finale", { exact: true }).first()).toBeVisible();
  });

  it("toggles playback with Space only when something is playable", async () => {
    const app = await mountApp();
    await app.userEvent.keyboard(" ");
    await expect.element(page.getByRole("button", { name: "Play", exact: true })).toBeVisible();
    expect(app.requests.some(r => r.path.includes("/transport/"))).toBe(false);

    await userEvent.click(navLink("Albums"));
    await app.vi.waitFor(() => expect(new URL(window.location.href).pathname).toBe("/albums"));
    await userEvent.click(page.getByRole("button", { name: "Play Suite", exact: true }));
    await app.vi.waitFor(() => expect(app.getZone().state).toBe("playing"));
    await expect.element(page.getByRole("button", { name: "Pause", exact: true })).toBeVisible();

    // Move focus to the page body so the global shortcut handles Space.
    const stage = document.querySelector("main") as HTMLElement;
    stage.tabIndex = -1;
    stage.focus();
    await app.vi.waitFor(() => expect(document.activeElement).toBe(stage));
    await app.userEvent.keyboard(" ");
    await app.vi.waitFor(() => expect(app.getZone().state).toBe("paused"));
    await app.userEvent.keyboard(" ");
    await app.vi.waitFor(() => expect(app.getZone().state).toBe("playing"));
  });
});

describe("player bar and queue", () => {
  it("plays an album, shows it in the queue drawer, and jumps between items", async () => {
    const app = await mountApp("/albums");
    await userEvent.click(page.getByRole("button", { name: "Play Suite", exact: true }));
    await app.vi.waitFor(() => expect(app.getZone().state).toBe("playing"));
    await expect.element(page.getByRole("contentinfo", { name: "Player controls" }))
      .toContainElement(page.getByRole("button", { name: "Overture" }));

    const queueToggle = page.getByRole("button", { name: "Toggle queue" });
    await userEvent.click(queueToggle);
    const queue = page.getByRole("complementary", { name: "Playback Queue" });
    await expect.element(queue).toBeVisible();
    await expect.element(queue.getByRole("button", { name: "Play Finale" })).toBeVisible();
    await userEvent.click(queue.getByRole("button", { name: "Play Finale" }));
    await app.vi.waitFor(() => expect(app.getZone().currentTrack?.title).toBe("Finale"));

    // Row actions reveal on hover, exactly like the library rows.
    const remove = queue.getByRole("button", { name: "Remove Overture" });
    await queue.getByRole("button", { name: "Play Overture" }).hover();
    await userEvent.click(remove);
    await app.vi.waitFor(() => expect(app.getZone().queue).toHaveLength(1));
    // Removing the item before the current one keeps Finale playing.
    expect(app.getZone().currentTrack?.title).toBe("Finale");
    expect(app.getZone().currentIndex).toBe(0);
    await userEvent.click(queueToggle);
    // The drawer unmounts when closed, so assert absence rather than visibility.
    await app.vi.waitFor(() => expect(queue.elements()).toHaveLength(0));
  });

  it("opens the device picker and transfers playback to another zone", async () => {
    const kitchen: ZoneSnapshot = {
      ...zone(), zoneId: "player:kitchen", volume: 40,
      renderer: { id: "player:kitchen", kind: "upnp", name: "Kitchen", location: "", host: "",
        hasVolume: true, supportsSetNext: true, supportsSeek: false, supportsEvents: true, sinkProtocols: [] },
    };
    const app = await mountApp("/albums", { zones: [zone(), kitchen] });
    // Transfer requires an active queue item; start the album first.
    await userEvent.click(page.getByRole("button", { name: "Play Suite", exact: true }));
    await app.vi.waitFor(() => expect(app.getZone().state).toBe("playing"));
    await userEvent.click(page.getByRole("button", { name: "Select playback device" }).first());
    await expect.element(page.getByText("Connect to a device")).toBeVisible();
    await userEvent.click(page.getByRole("button", { name: "Move playback to Kitchen" }));
    await app.vi.waitFor(() => expect(app.requests.some(r =>
      r.method === "POST" && r.path.endsWith("/transfer") &&
      (r.body as { toZoneId: string }).toZoneId === "player:kitchen")).toBe(true));
  });

  it("mutes and unmutes through the player bar", async () => {
    const app = await mountApp();
    const mute = page.getByRole("button", { name: "Mute", exact: true });
    await mute.hover();
    await userEvent.click(mute);
    await app.vi.waitFor(() => expect(app.getZone().muted).toBe(true));
    await expect.element(page.getByRole("button", { name: "Unmute", exact: true })).toBeVisible();
    await userEvent.click(page.getByRole("button", { name: "Unmute", exact: true }));
    await app.vi.waitFor(() => expect(app.getZone().muted).toBe(false));
  });
});

describe("library screens", () => {
  it("plays songs from the virtualized list and reports a failed request", async () => {
    const app = await mountApp("/songs");
    await expect.element(page.getByRole("heading", { name: "Songs", exact: true })).toBeVisible();
    const play = page.getByRole("button", { name: "Play Overture", exact: true });
    await play.hover();
    await userEvent.click(play);
    await app.vi.waitFor(() => expect(app.getZone().state).toBe("playing"));

    // A failing refetch (new sort) surfaces an inline error instead of silence.
    app.failNextRequest();
    await userEvent.click(page.getByRole("combobox", { name: "Sort songs" }));
    await userEvent.click(page.getByRole("option", { name: /Title/ }));
    await app.vi.waitFor(() => {
      expect(document.querySelectorAll('[role="alert"]').length).toBeGreaterThan(0);
    });
  });

  it("creates a playlist from the empty-list dialog and opens it afterwards", async () => {
    const app = await mountApp("/playlists");
    await expect.element(page.getByText("Evening listening")).toBeVisible();
    await userEvent.click(page.getByRole("button", { name: "New Playlist" }));
    const input = page.getByPlaceholder("New playlist name…");
    await expect.element(input).toBeVisible();
    await input.fill("Late night");
    await userEvent.click(page.getByRole("button", { name: "Create", exact: true }));
    await app.vi.waitFor(() => expect(app.playlists).toHaveLength(2));
    await app.vi.waitFor(() => expect(page.getByText("Late night").elements().length).toBeGreaterThan(0));
  });

  it("opens an album detail from the albums grid and starts playback", async () => {
    const app = await mountApp("/albums");
    await userEvent.click(page.getByRole("button", { name: "Open Suite by Test Artist" }).first());
    await app.vi.waitFor(() => expect(new URL(window.location.href).pathname).toBe("/albums/Test-Artist-Suite/local-suite"));
    await expect.element(page.getByRole("heading", { name: "Suite", exact: true })).toBeVisible();
    await userEvent.click(page.getByRole("button", { name: "Play Overture", exact: true }));
    await app.vi.waitFor(() => expect(app.getZone().currentTrack?.title).toBe("Overture"));
  });
});

describe("responsive layouts", () => {
  it("swaps the sidebar for bottom navigation on small screens", async () => {
    const app = await mountApp();
    await page.viewport(390, 844);
    await app.vi.waitFor(() => expect(page.getByRole("navigation", { name: "Mobile navigation" }).elements().length).toBe(1));
    const mobileNav = page.getByRole("navigation", { name: "Mobile navigation" });
    // The mobile bar swaps Radio for Albums/Artists; Albums is the library entry point.
    await expect.element(mobileNav.getByRole("link", { name: "Albums" })).toBeVisible();
    await userEvent.click(mobileNav.getByRole("link", { name: "Albums" }));
    await app.vi.waitFor(() => expect(new URL(window.location.href).pathname).toBe("/albums"));

    await userEvent.click(mobileNav.getByRole("link", { name: "Home" }));
    await app.vi.waitFor(() => expect(new URL(window.location.href).pathname).toBe("/"));
    await page.viewport(1280, 800);
    await app.vi.waitFor(() => {
      expect(page.getByRole("navigation", { name: "Main navigation" }).elements().length).toBe(1);
    });
  });

  it("opens the queue as a bottom sheet on small screens", async () => {
    const app = await mountApp("/albums");
    await page.viewport(390, 844);
    await app.vi.waitFor(() => expect(page.getByRole("navigation", { name: "Mobile navigation" }).elements().length).toBe(1));
    await userEvent.click(page.getByRole("button", { name: "Play Suite", exact: true }));
    await app.vi.waitFor(() => expect(app.getZone().state).toBe("playing"));

    // Mobile has no Toggle-queue button; the mini-player opens the full-screen
    // player, whose "Open queue" action raises the queue sheet instead.
    await userEvent.click(page.getByRole("button", { name: /^Overture/ }));
    await userEvent.click(page.getByRole("button", { name: "Open queue" }));
    // The mobile queue renders as a dialog sheet, not the desktop aside.
    const sheet = page.getByRole("dialog", { name: "Playback Queue" });
    await expect.element(sheet).toBeVisible();
    await expect.element(sheet.getByRole("button", { name: "Play Finale" })).toBeVisible();

    await userEvent.click(sheet.getByRole("button", { name: "Close queue" }));
    await app.vi.waitFor(() => expect(sheet.elements()).toHaveLength(0));
    await page.viewport(1280, 800);
  });
});

describe("device visibility", () => {
  it("hides and unhides a speaker straight from the device list", async () => {
    const kitchen = zone({
      zoneId: "uuid:kitchen",
      deviceIdentity: "uuid:kitchen",
      private: false,
      renderer: {
        id: "uuid:kitchen", kind: "cast", name: "Kitchen Cast", location: "", host: "",
        hasVolume: true, supportsSetNext: false, supportsSeek: true, supportsEvents: true, sinkProtocols: [],
      },
    });
    const app = await mountApp("/settings", { zones: [zone(), kitchen] });

    // The row carries a direct hide action — no edit dialog needed.
    const hideButton = page.getByRole("button", { name: "Hide Kitchen Cast" });
    await expect.element(hideButton).toBeVisible();
    await userEvent.click(hideButton);

    // The server re-emits zones.updated: the row leaves the list and the
    // recovery list picks the device up.
    await app.vi.waitFor(() => {
      expect(page.getByRole("button", { name: "Hide Kitchen Cast" }).elements()).toHaveLength(0);
    });
    await expect.element(page.getByText("Hidden devices (1)")).toBeVisible();

    // Unhide brings the speaker back to the list.
    await userEvent.click(page.getByRole("button", { name: "Unhide" }));
    await app.vi.waitFor(() => {
      expect(page.getByRole("button", { name: "Edit Kitchen Cast" }).elements()).toHaveLength(1);
    });
    await app.vi.waitFor(() => {
      expect(page.getByText("Hidden devices (1)").elements()).toHaveLength(0);
    });
  });
});
