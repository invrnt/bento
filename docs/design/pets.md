# Pets

Design document for the **Mascotas** half of *Personas y mascotas*: Bento finds the cats and dogs in your photos, groups
each animal, and lets you name, merge and correct them like people. It extends [`people.md`](people.md); routes, stored
data and sync are in [`../api/people-contract.md`](../api/people-contract.md); models and measurements are in
[`../research/pet-models-2027.md`](../research/pet-models-2027.md).

## Decisions (maintainer, 2027-01-02)

- P1. One screen, one switch: **Personas y mascotas**. Pets are on when People is on. Same rules as people: desktop
  analyzes, phones show and correct, everything is local and travels encrypted.
- P2. Cats and dogs only. The models do not know other animals, and a wrong "pet" is worse than a missing one.
- P3. Precision before recall, stricter than for people: two look-alike dogs in one group is a bug. What the grouping is
  not sure of becomes a question ("¿Es Luna?"), never a guess.
- P4. Only animals that are part of your life are shown: an unnamed pet appears once it is in at least 4 photos taken on at
  least 3 different days. Street dogs of one afternoon stay out.
- P5. A person and a pet never mix: not in a group, not by merging.

## Experience

- The screen has the sections **Personas** (named), **Mascotas** (named, then unnamed) and **Personas sin nombre**, and a
  filter *Todo · Personas · Mascotas*, shown only when there are both. People are round crops; pets are **rounded squares**
  showing the whole animal, so they are told apart at a glance.
- An unnamed pet says "¿Cómo se llama?". The name dialog of a pet says "Ponle nombre a tu mascota".
- Typing a name that another one of the same kind already has offers to put them together ("Ya tienes a Luna. ¿Es la
  misma?") instead of making a second Luna.
- **Questions.** When there is something to ask, a card above the sections shows up to 4 crops of the group and asks
  "¿Es Luna?" with **Sí, es Luna** / **No**; with two candidates it asks "¿Quién es?" with one button each and **Ninguna**.
  **Ahora no** skips it until the screen is opened again. Each answer moves to the next question at once, has an undo in
  the toast, and is remembered on every device. Only named pets are asked about: the first step is always a name.
- "No es una mascota" on an unnamed group hides it (the same as Ocultar) and, as with people, what later joins that group
  stays hidden.
- The viewer's info panel lists pets on their own line, with a paw.
- Settings show one state line for both, and one progress bar (faces first, then pets).

## Grouping

`bento_domain::people::group_faces` runs once over the faces and once over the pets, with other numbers:

| | Faces | Pets |
|---|---|---|
| Vector | SFace, 128 | DINOv2-small for animal identification, 384 |
| Joins a group at | 0.45 | 0.35 |
| Groups merge at | 0.50 | 0.40 |
| Two in the same photo | may be one (mirrors, collages) | are two animals: never one group |
| Between two named ones | the closest | the closest, if it wins by more than 0.03; otherwise it is asked |
| Listed when unnamed | 3 faces | 4 photos on 3 days |
| Asked about a named one | no | at 0.55 or less |

Why these numbers: between 191 dogs photographed in the same places, 15 % of the pairs would share a group at 0.50 and
7 % at 0.40; in a real library of 2,277 photos the strict numbers keep 98 % of the cat and 94 % of the dog in one group
each with no other animal inside, and the rest within 0.55 of it (so it is asked). Cats and dogs are grouped together,
not apart, because the detector sometimes calls one cat a dog; the group's kind is what most of its photos say.

**Cover:** the photo that is most like the rest of the group, not the largest one (a close-up of a belly).

## Later

Choosing the cover; search by pet; other animals; questions about people.
