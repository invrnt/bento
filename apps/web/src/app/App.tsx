import { Fragment, useCallback, useEffect, useMemo, useState } from "react";

import type { Space } from "../api/spaces";
import { personalSpaceId, spacesApi } from "../api/spaces";
import { AppShell } from "../components/AppShell";
import { ErrorState, LoadingState } from "../components/States";
import { showToast } from "../components/Toast";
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
import { CreateSpaceDialog } from "../features/spaces/create/CreateSpaceDialog";
import { InvitePage } from "../features/spaces/join/InvitePage";
import { inviteHref, inviteLinkFromLocation } from "../features/spaces/join/inviteLink";
import { SpacePeoplePage } from "../features/spaces/people/SpacePeoplePage";
import { SpaceProvider } from "../features/spaces/SpaceContext";
import { SpaceNotice } from "../features/spaces/SpaceNotice";
import { SpaceSwitcher } from "../features/spaces/SpaceSwitcher";
import { spaceName } from "../features/spaces/spaceModel";
import { useSpaceRouting } from "../features/spaces/useSpaceRouting";
import { UpdatePrompt } from "../features/updates/UpdatePrompt";
import { t } from "../i18n/dictionary";
import { navigateToSpace } from "../lib/navigation";
import { currentSpaceHref, splitSpacePath } from "../lib/spacePath";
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
  navItemsFor,
  notFoundRoute,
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
  const [createSpaceOpen, setCreateSpaceOpen] = useState(false);
  const readLocation = useCallback(() => setLocation(currentLocation()), []);
  const space = useSpaceRouting({
    onReplaced: readLocation,
    pathname: location.pathname,
    search: location.search,
  });
  const spacesOn = space.data?.enabled === true;
  // Inside a shared space the pages see the same paths as in Mi espacio.
  const { pathname } = splitSpacePath(location.pathname);
  const found = useMemo(() => resolveRoute(location.pathname), [location.pathname]);
  const isInvite = found.titleKey === "route.invite.title";
  // Without shared spaces `/invite` is an unknown page, as it always was.
  const route = isInvite && !spacesOn ? notFoundRoute : found;
  const onInviteRoute = isInvite && spacesOn;
  const inviteUnknown = isInvite && !space.data && !space.failed;
  const onJoinRoute = route.titleKey === "route.join.title";

  const navigate = useCallback(
    (href: string) => {
      window.history.pushState({}, "", currentSpaceHref(href));
      readLocation();
    },
    [readLocation],
  );

  useEffect(() => {
    window.addEventListener("popstate", readLocation);

    return () => window.removeEventListener("popstate", readLocation);
  }, [readLocation]);

  // Desktop: subscribe once at bootstrap (main buffers until then) to join links and notification clicks.
  useEffect(
    () =>
      onDeepLink((link) => {
        const href = link.kind === "join" ? `/join?c=${encodeURIComponent(link.code)}` : inviteHref(link.link);
        if (href) navigate(href);
      }),
    [navigate],
  );
  useDesktopNavigation(navigate);

  const showingFirstRun = gate.kind === "first-run" && !onJoinRoute && !onInviteRoute;
  useStarPrompt(gate.kind === "app" && !onJoinRoute && !onInviteRoute);

  // What the window decided to show; the packaged desktop smoke reads it to prove a new profile reaches setup.
  useEffect(() => {
    document.documentElement.dataset.gate = onJoinRoute ? "join" : onInviteRoute ? "invite" : gate.kind;
  }, [gate.kind, onInviteRoute, onJoinRoute]);

  const sharedName = space.shared ? spaceName(space.shared) : null;
  useEffect(() => {
    const page = showingFirstRun ? t("firstRun.documentTitle") : t(route.titleKey);
    document.title = [page, showingFirstRun ? null : sharedName, t("app.brand")].filter(Boolean).join(" · ");
  }, [route.titleKey, sharedName, showingFirstRun]);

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

  async function openSpace(spaceId: string) {
    await space.refresh();
    navigateToSpace(spaceId);
  }

  async function dismissSpace(ended: Space) {
    try {
      await spacesApi.dismiss(ended.id);
      await space.refresh();
    } catch {
      showToast({ message: t("spaces.ended.dismissFailed"), tone: "danger" });
    }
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

  if (gate.kind === "loading" || (inviteUnknown && gate.kind !== "unavailable")) {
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

  if (onInviteRoute) {
    return (
      <InvitePage
        link={inviteLinkFromLocation(location.search, location.hash)}
        member={member}
        onBack={() => navigate(defaultRoute)}
        onOpenSpace={(spaceId) => void openSpace(spaceId)}
        onSetUp={() => {
          startSetup();
          navigate(defaultRoute);
        }}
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
    <SpaceProvider data={space.data} spaceId={space.spaceId}>
      <AppShell
        activePath={location.pathname}
        homeHref={currentSpaceHref(defaultRoute)}
        navItems={navItemsFor(space.spaceId)}
        onNavigate={navigate}
        onSearch={submitSearch}
        searchContext={searchContextFor(pathname)}
        searchQuery={shownSearchQuery(pathname, location.search)}
        sidebarStatus={<ConnectedSidebarStatus onNavigate={navigate} />}
        spaceSwitcher={
          space.data?.enabled ? (
            <SpaceSwitcher
              currentId={space.spaceId}
              data={space.data}
              onCreate={() => setCreateSpaceOpen(true)}
              onDismiss={(ended) => void dismissSpace(ended)}
              onOpenPeople={(spaceId) => navigateToSpace(spaceId, "/people")}
              onSelect={space.switchTo}
            />
          ) : null
        }
        status={<ConnectedActivityStatusPill onNavigate={navigate} />}
      >
        {vaultState === "bootstrapping" && space.spaceId === personalSpaceId ? <BootstrapBanner /> : null}
        {vaultState === "ready" ? <PairingRequestsBanner /> : null}
        {space.standing.kind === "ready" ? (
          // A new space is a new page: cursors, selection, clipboard and answers on their way go with the old one.
          <Fragment key={space.spaceId}>
            {space.shared ? (
              <SpaceNotice notReady={space.notReady} onRetry={space.retryNotReady} space={space.shared} />
            ) : null}
            <RouteContent
              onNavigate={navigate}
              onStartSetup={startSetup}
              pathname={pathname}
              routeKey={route.titleKey}
              search={location.search}
              space={space.shared}
              urlKey={`${pathname}${location.search}`}
            />
          </Fragment>
        ) : space.standing.kind === "unreachable" ? (
          <ErrorState body={t("spaces.unreachable")} onRetry={() => void space.refresh()} />
        ) : (
          <LoadingState label={t("spaces.loading")} />
        )}
        {spacesOn ? (
          <CreateSpaceDialog
            onClose={() => setCreateSpaceOpen(false)}
            onCreated={(created) => void openSpace(created.id)}
            open={createSpaceOpen}
          />
        ) : null}
        <KeyboardShortcutsHelp />
        <UpdatePrompt />
        <DownloadsTray />
      </AppShell>
    </SpaceProvider>
  );
}

/** The current URL, after replacing in history a retired path (`/jobs` → `/activity`) or the bare root. */
function currentLocation() {
  if (window.location.pathname === "/") {
    window.history.replaceState({}, "", currentSpaceHref(defaultRoute));
  }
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
  space,
  urlKey,
}: {
  onNavigate: (href: string) => void;
  onStartSetup: () => void;
  pathname: string;
  routeKey: string;
  search: string;
  /** The shared space on screen, if any. */
  space: Space | null;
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
    case "route.spacePeople.title":
      return space ? <SpacePeoplePage space={space} /> : <NotFound />;
    default:
      return <NotFound />;
  }
}

function NotFound() {
  return <RoutePlaceholder bodyKey="route.notFound.body" titleKey="route.notFound.title" />;
}
