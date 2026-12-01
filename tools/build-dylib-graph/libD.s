	.text
	.globl _d_value
_d_value:
	stp x29, x30, [sp, #-16]!
	mov x29, sp
	adrp x16, _c_value@GOTPAGE
	ldr x16, [x16, _c_value@GOTPAGEOFF]
	blr x16
	add x0, x0, #40
	ldp x29, x30, [sp], #16
	ret
