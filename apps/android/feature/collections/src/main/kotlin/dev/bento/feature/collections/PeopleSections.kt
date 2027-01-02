package dev.bento.feature.collections

import dev.bento.api.generated.PersonResponse
import dev.bento.data.isPet
import dev.bento.strings.R as StringsR
import java.text.Normalizer
import java.util.Locale

/** What "Personas y mascotas" shows; the choice is offered only while there are both. */
enum class PeopleFilter(val label: Int) {
    All(StringsR.string.people_filter_all),
    People(StringsR.string.people_section_people),
    Pets(StringsR.string.people_section_pets);

    fun shows(pet: Boolean): Boolean = when (this) {
        All -> true
        People -> !pet
        Pets -> pet
    }
}

enum class PeopleSectionKind(val title: Int) {
    People(StringsR.string.people_section_people),
    Pets(StringsR.string.people_section_pets),
    Unnamed(StringsR.string.people_section_unnamed)
}

data class PeopleSection(val kind: PeopleSectionKind, val items: List<PersonResponse>)

internal fun hasPeopleAndPets(items: List<PersonResponse>): Boolean = items.any { it.isPet } && items.any { !it.isPet }

/**
 * The sections of the screen, without the empty ones: named people, pets (named first) and unnamed people. Each keeps
 * the order of the server.
 */
internal fun peopleSections(items: List<PersonResponse>, filter: PeopleFilter): List<PeopleSection> {
    val (pets, people) = items.filter { filter.shows(it.isPet) }.partition { it.isPet }
    val (named, unnamed) = people.partition { it.named }
    return listOf(
        PeopleSection(PeopleSectionKind.People, named),
        PeopleSection(PeopleSectionKind.Pets, pets.sortedByDescending { it.named }),
        PeopleSection(PeopleSectionKind.Unnamed, unnamed)
    ).filter { it.items.isNotEmpty() }
}

private val accents = Regex("\\p{Mn}+")
private val spaces = Regex("\\s+")

/** "  LÚNA " and "luna" are the same name. */
internal fun sameName(a: String?, b: String?): Boolean = a != null && b != null && nameKey(a) == nameKey(b)

private fun nameKey(name: String): String {
    val plain = Normalizer.normalize(name.trim(), Normalizer.Form.NFD).replace(accents, "")
    return plain.replace(spaces, " ").lowercase(Locale.ROOT)
}
