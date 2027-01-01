/* The three things the package cannot write in Blood: lending a view of Rust's memory, handing
 * Rust a callback, and naming the callback's C type. Everything else calls moq-ffi directly. */

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* UniFFI's C ABI, mirrored by `moq.internal.Buffer` and `moq.internal.Status`. */
typedef struct {
	uint64_t capacity;
	uint64_t len;
	uint8_t *data;
} moq_blood_buffer;

typedef struct {
	int8_t code;
	moq_blood_buffer error;
} moq_blood_status;

typedef struct {
	int32_t len;
	const uint8_t *data;
} moq_blood_bytes;

typedef void (*moq_blood_continuation)(uint64_t token, int8_t code);

/* Exported by internal.blood. Runs on a moq-ffi worker, or on the polling thread when the future was
 * already ready. */
extern void moq_blood_wake(uint64_t token, int32_t code);

extern moq_blood_buffer ffi_moq_ffi_rustbuffer_from_bytes(moq_blood_bytes bytes, moq_blood_status *status);
extern void ffi_moq_ffi_rustbuffer_free(moq_blood_buffer buffer, moq_blood_status *status);

static void moq_blood_continue(uint64_t token, int8_t code)
{
	moq_blood_wake(token, code);
}

/* Neither buffer call fails short of a broken library, and the caller has no way to go on. */
static void moq_blood_check(const moq_blood_status *status, const char *what)
{
	if (status->code == 0)
		return;
	fprintf(stderr, "moq: %s failed\n", what);
	abort();
}

/* Copy `data` into a buffer Rust owns. */
moq_blood_buffer moq_blood_buffer_new(const uint8_t *data, size_t len)
{
	moq_blood_status status = {0};
	moq_blood_bytes bytes = {0};
	moq_blood_buffer buffer;

	if (len > INT32_MAX) {
		fprintf(stderr, "moq: a value of %zu bytes is over the 2 GiB limit of one call\n", len);
		abort();
	}
	bytes.len = (int32_t)len;
	bytes.data = len ? data : NULL;
	buffer = ffi_moq_ffi_rustbuffer_from_bytes(bytes, &status);
	moq_blood_check(&status, "allocating a buffer");
	return buffer;
}

/* Copy `buffer` into `out`, which holds its `len` bytes, and give it back to Rust. */
void moq_blood_buffer_take(moq_blood_buffer buffer, uint8_t *out, size_t len)
{
	moq_blood_status status = {0};

	if (len != buffer.len) {
		fprintf(stderr, "moq: read %zu of a buffer's %llu bytes\n", len, (unsigned long long)buffer.len);
		abort();
	}
	if (len)
		memcpy(out, buffer.data, len);
	ffi_moq_ffi_rustbuffer_free(buffer, &status);
	moq_blood_check(&status, "freeing a buffer");
}

/* A call with no way to report a failure hit a panic in Rust. */
void moq_blood_panicked(const uint8_t *message, size_t len)
{
	fprintf(stderr, "moq: panicked: %.*s\n", (int)len, (const char *)message);
	abort();
}

#define MOQ_BLOOD_POLL(kind)                                                                                          \
	extern void ffi_moq_ffi_rust_future_poll_##kind(uint64_t future, moq_blood_continuation callback, uint64_t data); \
	void moq_blood_poll_##kind(uint64_t future, uint64_t token)                                                       \
	{                                                                                                                 \
		ffi_moq_ffi_rust_future_poll_##kind(future, moq_blood_continue, token);                                       \
	}

MOQ_BLOOD_POLL(void)
MOQ_BLOOD_POLL(i8)
MOQ_BLOOD_POLL(u64)
MOQ_BLOOD_POLL(rust_buffer)
