package at.schem.nucleation

/**
 * A failed call, with the engine's own explanation when it gave one.
 *
 * `getOrThrow()` on a generated `Result` throws "Rust error result for
 * NucleationError"; [orThrow] throws this instead.
 */
class NucleationException internal constructor(
    val code: NucleationError,
    /** Empty when the engine gave no explanation. */
    val detail: String,
    cause: Throwable,
) : RuntimeException(if (detail.isEmpty()) code.name else "${code.name}: $detail", cause)

// Most calls neither set nor clear the engine's per-thread explanation, so text
// already reported belongs to an earlier failure: none beats a wrong one.
private val reported = ThreadLocal.withInitial { "" }

/**
 * The value, or a [NucleationException] saying what went wrong. Call it on the
 * thread that made the failing call, before another call.
 */
fun <T> Result<T>.orThrow(): T = getOrElse { error ->
    if (error !is NucleationErrorError) throw error
    val code = error.getValue()
    val detail = code.detail().let { if (it == reported.get()) "" else it }
    if (detail.isNotEmpty()) reported.set(detail)
    throw NucleationException(code, detail, error)
}

/** The encoded file, ready for `File.writeBytes` or a response body. */
@OptIn(ExperimentalUnsignedTypes::class)
fun SchematicBytes.toByteArray(): ByteArray =
    UByteArray(len().toInt()).also { copyInto(0u, it) }.asByteArray()
