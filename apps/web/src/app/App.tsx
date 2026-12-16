import { useCallback, useEffect, useMemo, useState } from "react";

import { AppShell } from "../components/AppShell";
import { ErrorState, LoadingState } from "../components/States";
import { DownloadsTray } from "../features/downloads/DownloadsTray";
import { useStarPrompt } from "../features/feedback/starPrompt";
import { BootstrapBanner } from "../features/onboarding/BootstrapProgress";
import { onDeepLink } from "../features/onboarding/desktopHost";
import type { FirstRunProps } from "../features/onboarding/FirstRun";
import { FirstRun } from "../features/onboarding/FirstRun";
import { chooseLocalMode, forgetLocalMode } from "../features/onboarding/localMode";
import { useAppGate } from "../features/onboarding/useAppGate";
import { JoinScreen } from "../features/pairing/JoinScreen";
import { PairingRequestsBanner } from "../features/pairing/PairingRequestsBanner";
import { KeyboardShortcutsHelp } from "../features/shortcuts/KeyboardShortcutsDialog";
import { UpdatePrompt } from "../features/updates/UpdatePrompt";
import { t } from "../i18n/dictionary";
import { ActivityRoute } from "../routes/activity";
import { AlbumsRoute } from "../routes/albums";
import { AlbumDetailRoute } from "../routes/albumsDetail";
import { DocumentsRoute } from "../routes/documents";
import { DriveRoute } from "../routes/drive";
import { FavoritesRoute } from "../routes/favorites";
import { JoinRoute } from "../routes/join";
import { PhotosRoute } from "../routes/photos";
import { PhotoDetailRoute } from "../routes/photosDetail";
import { RoutePlaceholder } from "../routes/RoutePlaceholder";
import {
  navItems,
  redirectFor,
  resolveRoute,
  searchContextFor,
  searchHref,
  shownSearchQuery,
} from "../routes/routeConfig";
import { SearchRoute } from "../routes/search";
import { SettingsRoute } from "../routes/settings";
import { TrashRoute } from "../routes/trash";
import { ConnectedActivityStatusPill, ConnectedSidebarStatus, useDesktopNavigation } from "./status";

const defaultRoute = "/photos";

export function App() {
  const [location, setLocation] = useState(() => currentLocation());
  const { gate, refresh, setGate } = useAppGate();
  const [firstRunStart, setFirstRunStart] = useState<FirstRunProps["initialStep"]>("welcome");
  const pathname = location.pathname;
  const route = useMemo(() => resolveRoute(pathname), [pathname]);
  const onJoinRoute = route.titleKey === "route.join.title";

  const navigate = useCallback((href: string) => {
    window.history.pushState({}, "", href);
    setLocation(currentLocation());
  }, []);

  useEffect(() => {
    if (window.location.pathname === "/") {
      window.history.replaceState({}, "", defaultRoute);
      setLocation(currentLocation());
    }

    function onPopState() {
      setLocation(currentLocation());
    }

    window.addEventListener("popstate", onPopState);

    return () => window.removeEventListener("popstate", onPopState);
  }, []);

  // Desktop: subscribe once at bootstrap (main buffers until then) to join links and notification clicks.
  useEffect(() => onDeepLink((link) => navigate(`/join?c=${encodeURIComponent(link.code)}`)), [navigate]);
  useDesktopNavigation(navigate);

  const showingFirstRun = gate.kind === "first-run" && !onJoinRoute;
  useStarPrompt(gate.kind === "app" && !onJoinRoute);

  // What the window decided to show; the packaged desktop smoke reads it to prove a new profile reaches setup.
  useEffect(() => {
    document.documentElement.dataset.gate = onJoinRoute ? "join" : gate.kind;
  }, [gate.kind, onJoinRoute]);

  useEffect(() => {
    document.title = `${showingFirstRun ? t("firstRun.documentTitle") : t(route.titleKey)} · ${t("app.brand")}`;
  }, [route.titleKey, showingFirstRun]);

  function submitSearch(query: string) {
    navigate(searchHref(pathname, query));
  }

  async function enterLibrary() {
    await refresh();
    navigate(defaultRoute);
  }

  async function keepLocal() {
    await chooseLocalMode();
    setGate({ kind: "app", vault: null });
    navigate(defaultRoute);
  }

  /** "Conectar mi Telegram" from Ajustes: reopen setup at the Telegram step (or unlock). */
  function startSetup() {
    forgetLocalMode();
    setFirstRunStart("telegram");
    void refresh().then((next) => {
      const member = next.kind === "app" && (next.vault?.state === "ready" || next.vault?.state === "bootstrapping");
      if (next.kind === "app" && !member) setGate({ kind: "first-run" });
    });
  }

  if (gate.kind === "loading") {
    return (
      <div className="grid min-h-dvh place-items-center bg-tray">
        <LoadingState label={t("setup.loading")} />
      </div>
    );
  }

  if (gate.kind === "unavailable") {
    return (
      <div className="grid min-h-dvh place-items-center bg-tray p-6">
        <ErrorState
          body={t("setup.unavailable.body")}
          className="max-w-lg"
          onRetry={() => {
            setGate({ kind: "loading" });
            void refresh();
          }}
          title={t("setup.unavailable.title")}
        />
      </div>
    );
  }

  const member = gate.kind === "app" && (gate.vault?.state === "ready" || gate.vault?.state === "bootstrapping");

  if (onJoinRoute) {
    return (
      <JoinRoute
        alreadyMember={member}
        hash={location.hash}
        initialStep={gate.kind === "locked" ? "choose" : "show"}
        onBack={() => navigate(defaultRoute)}
        onCreateVault={() => {
          setFirstRunStart("creating");
          setGate({ kind: "first-run" });
          navigate(defaultRoute);
        }}
        onDone={() => void enterLibrary()}
        onLocalOnly={gate.kind === "app" ? undefined : () => void keepLocal()}
        search={location.search}
      />
    );
  }

  if (gate.kind === "first-run") {
    return (
      <FirstRun
        initialStep={firstRunStart}
        key={firstRunStart}
        onExistingVault={() => setGate({ kind: "locked" })}
        onFinish={() => void enterLibrary()}
        onJoin={() => navigate("/join")}
        onLocalOnly={() => {
          setGate({ kind: "app", vault: null });
          navigate(defaultRoute);
        }}
        reconnect={gate.reconnect}
      />
    );
  }

  if (gate.kind === "locked") {
    return (
      <JoinScreen
        initialStep={gate.removed ? "removed" : "choose"}
        onDone={() => void enterLibrary()}
        onLocalOnly={() => void keepLocal()}
      />
    );
  }

  const vaultState = gate.vault?.state;

  return (
    <AppShell
      activePath={pathname}
      navItems={navItems}
      onNavigate={navigate}
      onSearch={submitSearch}
      searchContext={searchContextFor(pathname)}
      searchQuery={shownSearchQuery(pathname, location.search)}
      sidebarStatus={<ConnectedSidebarStatus onNavigate={navigate} />}
      status={<ConnectedActivityStatusPill onNavigate={navigate} />}
    >
      {vaultState === "bootstrapping" ? <BootstrapBanner /> : null}
      {vaultState === "ready" ? <PairingRequestsBanner /> : null}
      <RouteContent
        onNavigate={navigate}
        onStartSetup={startSetup}
        pathname={pathname}
        routeKey={route.titleKey}
        search={location.search}
        urlKey={`${pathname}${location.search}`}
      />
      <KeyboardShortcutsHelp />
      <UpdatePrompt />
      <DownloadsTray />
    </AppShell>
  );
}

/** The current URL, after replacing a retired path (`/jobs` → `/activity`) in history. */
function currentLocation() {
  const redirect = redirectFor(window.location.pathname);
  if (redirect) {
    window.history.replaceState({}, "", `${redirect}${window.location.search}${window.location.hash}`);
  }

  return {
    hash: window.location.hash,
    pathname: window.location.pathname,
    search: window.location.search,
  };
}

function RouteContent({
  onNavigate: navigate,
  onStartSetup,
  pathname,
  routeKey,
  search,
  urlKey,
}: {
  onNavigate: (href: string) => void;
  onStartSetup: () => void;
  pathname: string;
  routeKey: string;
  search: string;
  urlKey: string;
}) {
  switch (routeKey) {
    case "route.search.title":
      return <SearchRoute key={urlKey} search={search} />;
    case "route.photos.title":
      return <PhotosRoute onNavigate={navigate} search={search} />;
    case "route.photoDetail.title":
      return <PhotoDetailRoute key={pathname} />;
    case "route.albums.title":
      return <AlbumsRoute />;
    case "route.albumDetail.title":
      return <AlbumDetailRoute key={pathname} />;
    case "route.favorites.title":
      return <FavoritesRoute />;
    case "route.drive.title":
    case "route.driveFolder.title":
      return <DriveRoute key={pathname} pathname={pathname} />;
    case "route.documents.title":
      return <DocumentsRoute key={urlKey} />;
    case "route.settings.title":
      return <SettingsRoute onNavigate={navigate} onStartSetup={onStartSetup} pathname={pathname} search={search} />;
    case "route.activity.title":
      return <ActivityRoute />;
    case "route.trash.title":
      return <TrashRoute />;
    default:
      return <RoutePlaceholder bodyKey="route.notFound.body" titleKey="route.notFound.title" />;
  }
}
