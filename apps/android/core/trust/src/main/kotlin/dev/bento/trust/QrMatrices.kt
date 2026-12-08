package dev.bento.trust

import dev.bento.api.generated.QrMatrix as QrDto
import dev.bento.designsystem.component.QrMatrix

/** Backend QR (`{size, rows}`) to the design-system matrix. */
fun QrDto.toMatrix(): QrMatrix = QrMatrix.fromRows(rows)
