import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "../../api/client";
import type { SpaceComment, SpaceSocial, SpaceSocialApi } from "../../api/spaceSocial";
import { CommentsPanel } from "../../features/spaces/social/CommentsPanel";
import { SocialBar } from "../../features/spaces/social/SocialBar";
import { forgetSocialPeople, useAssetSocial } from "../../features/spaces/social/useAssetSocial";

const ana = 1;
const carlos = 2;
const beto = 3;

function comment(id: string, author: number, text: string, extra: Partial<SpaceComment> = {}): SpaceComment {
  return {
    author_user_id: author,
    can_delete: author === carlos,
    can_edit: author === carlos,
    created_at: "2026-12-29T18:05:00Z",
    deleted: false,
    deleted_by_user_id: null,
    edited: false,
    id,
    pending: false,
    text,
    ...extra,
  };
}

/** Carlos's view of one photo: the engine's rules, kept in memory. */
function fakeApi(start: Partial<SpaceSocial> = {}) {
  let state: SpaceSocial = {
    asset_id: "a1",
    comments: [],
    likes: { count: 0, liked_by_me: false, user_ids: [] },
    me_user_id: carlos,
    not_reading_user_ids: [],
    space_id: "spc_1",
    ...start,
  };
  const answer = () => Promise.resolve(structuredClone(state));
  const api: SpaceSocialApi = {
    addComment: vi.fn(async (_space, _asset, text) => {
      state.comments.push(comment(`c${state.comments.length + 1}`, carlos, text, { pending: true }));
      return answer();
    }),
    deleteComment: vi.fn(async (_space, id) => {
      state.comments = state.comments.map((c) =>
        c.id === id
          ? { ...c, can_delete: false, can_edit: false, deleted: true, deleted_by_user_id: carlos, text: null }
          : c,
      );
      return answer();
    }),
    editComment: vi.fn(async (_space, id, text) => {
      state.comments = state.comments.map((c) => (c.id === id ? { ...c, edited: true, text } : c));
      return answer();
    }),
    get: vi.fn(answer),
    setLike: vi.fn(async (_space, _asset, liked) => {
      const others = state.likes.user_ids.filter((id) => id !== carlos);
      const user_ids = liked ? [...others, carlos] : others;
      state = { ...state, likes: { count: user_ids.length, liked_by_me: liked, user_ids } };
      return answer();
    }),
  };
  return api;
}

const members = {
  listMembers: vi.fn(async () => ({
    items: [
      { name: "Ana", user_id: ana },
      { name: "Carlos", user_id: carlos },
      { name: "Beto", user_id: beto },
    ] as never,
  })),
};

function Viewer({ api }: { api: SpaceSocialApi }) {
  const social = useAssetSocial("spc_1", "a1", api, members);
  const [open, setOpen] = useState(false);
  return (
    <>
      <SocialBar commentsId="comments" commentsOpen={open} onToggleComments={() => setOpen(!open)} social={social} />
      {open ? <CommentsPanel id="comments" onClose={() => setOpen(false)} social={social} spaceId="spc_1" /> : null}
    </>
  );
}

afterEach(() => {
  cleanup();
  forgetSocialPeople();
});

describe("likes and comments in the viewer", () => {
  it("likes, comments, edits and deletes", async () => {
    const api = fakeApi({ likes: { count: 1, liked_by_me: false, user_ids: [ana] } });
    render(<Viewer api={api} />);

    const like = await screen.findByRole("button", { name: "Me gusta · 1" });
    expect(like.getAttribute("aria-pressed")).toBe("false");
    fireEvent.click(like);
    await screen.findByRole("button", { name: "Ya no me gusta · 2" });
    expect(api.setLike).toHaveBeenCalledWith("spc_1", "a1", true);

    fireEvent.click(screen.getByRole("button", { name: "Comentarios" }));
    const panel = await screen.findByRole("complementary", { name: "Comentarios" });
    await within(panel).findByText("Tú y Ana");
    within(panel).getByText("Nadie ha comentado todavía.");

    const field = within(panel).getByRole("textbox", { name: "Escribe un comentario" });
    fireEvent.change(field, { target: { value: "Qué día" } });
    fireEvent.keyDown(field, { key: "Enter" });
    await within(panel).findByText("Qué día");
    within(panel).getByText("· Enviando…");
    expect((field as HTMLTextAreaElement).value).toBe("");
    screen.getByRole("button", { name: "1 comentario" });

    fireEvent.click(within(panel).getByRole("button", { name: "Editar" }));
    const editing = within(panel).getByRole("textbox", { name: "Editar" });
    fireEvent.change(editing, { target: { value: "Qué día tan bonito" } });
    fireEvent.click(within(panel).getByRole("button", { name: "Guardar" }));
    await within(panel).findByText("Qué día tan bonito");
    within(panel).getByText("· editado");

    fireEvent.click(within(panel).getByRole("button", { name: "Eliminar" }));
    await waitFor(() => expect(within(panel).queryByText("Qué día tan bonito")).toBeNull());
    screen.getByRole("button", { name: "Comentarios" });
  });

  it("shows what others wrote, who deleted one, and who cannot see them yet", async () => {
    const api = fakeApi({
      comments: [
        comment("c1", ana, "Hola", { edited: true }),
        comment("c2", beto, null as never, { deleted: true, deleted_by_user_id: ana, text: null }),
      ],
      not_reading_user_ids: [beto],
    });
    render(<Viewer api={api} />);
    fireEvent.click(await screen.findByRole("button", { name: "1 comentario" }));
    const panel = await screen.findByRole("complementary", { name: "Comentarios" });
    await within(panel).findByText("Ana");
    within(panel).getByText("Hola");
    within(panel).getByText("Eliminado por Ana");
    within(panel).getByText("Beto aún no ve me gusta ni comentarios: necesita actualizar Bento.");
    within(panel).getByText("A nadie le gusta todavía");
    expect(within(panel).queryByRole("button", { name: "Editar" })).toBeNull();
  });

  it("says when the daily limit is reached", async () => {
    const api = fakeApi();
    api.addComment = vi.fn(async () => {
      throw new ApiError("limit", 429, {});
    });
    render(<Viewer api={api} />);
    fireEvent.click(await screen.findByRole("button", { name: "Comentarios" }));
    const field = await screen.findByRole("textbox", { name: "Escribe un comentario" });
    fireEvent.change(field, { target: { value: "Otro" } });
    fireEvent.keyDown(field, { key: "Enter" });
    await screen.findByText("Llegaste al límite de hoy en este espacio. Inténtalo mañana.");
    expect((field as HTMLTextAreaElement).value).toBe("Otro");
  });
});
