	.text
	.globl _c_value
_c_value:
	stp x29, x30, [sp, #-16]!
	mov x29, sp
	adrp x16, _b_value@GOTPAGE
	ldr x16, [x16, _b_value@GOTPAGEOFF]
	blr x16
	add x0, x0, #30
	ldp x29, x30, [sp], #16
	ret
