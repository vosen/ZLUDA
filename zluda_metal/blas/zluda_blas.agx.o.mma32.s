00000000000551aa <gemm_mma32_f32>:
   551aa: 62 00 00 00  	mov_imm r0l, 0
   551ae: 72 05 34 00  	get_sr r1, sr52 (thread_index_in_simdgroup)
   551b2: 62 2d 00 00 00 00    	mov_imm r11, 0
   551b8: 72 65 02 10  	get_sr r57, sr2 (threadgroup_position_in_grid.z)
   551bc: 2e 89 00 20 24 02 00 00      	bfeil r2, 0, r1, 2
   551c4: 2e 8d 00 20 24 01 00 00      	bfeil r3, 0, r1, 1
   551cc: 0e 05 00 20 a4 00 00 00      	iadd r1, 0, r1, lsl 1
   551d4: 7e 61 44 42 80 10    	and	r56, r2, 4
   551da: 7e 71 46 32 80 10    	and	r60, r3, 3
   551e0: 7e 6d 46 42 80 10    	and	r59, r3, 4
   551e6: 7e 75 42 22 80 10    	and	r61, r1, 2
   551ec: 7e 09 70 8a e7 05    	or	r2, r56, r60
   551f2: 7e 05 76 aa e7 05    	or	r1, r59, r61
   551f8: 12 e9 ba 01 00 94 01 10 00 10	icmpsel ueq, r58, u29, 0, u10, 0
   55202: 7e 15 ac 09 80 00    	bitop 0101, r5, u22, 0
   55208: 7e 11 aa 09 80 00    	bitop 0101, r4, u21, 0
   5520e: 7e 11 a4 09 80 10    	bitop 0101, r36, u18, 0
   55214: 7e 15 a6 09 80 10    	bitop 0101, r37, u19, 0
   5521a: 7e 79 a0 09 80 10    	bitop 0101, r62, u16, 0
   55220: 7e 39 96 09 80 20    	bitop 0101, r78, u11, 0
   55226: 7e 3d 98 09 80 20    	bitop 0101, r79, u12, 0
   5522c: 7e 29 92 09 80 20    	bitop 0101, r74, u9, 0
   55232: 7e 31 8a 09 80 20    	bitop 0101, r76, u5, 0
   55238: 7e 35 8c 09 80 20    	bitop 0101, r77, u6, 0
   5523e: 7e 19 86 09 80 10    	bitop 0101, r38, u3, 0
   55244: 7e 1d 88 09 80 10    	bitop 0101, r39, u4, 0
   5524a: 7e 19 82 09 80 00    	bitop 0101, r6, u1, 0
   55250: 7e 21 80 09 80 00    	bitop 0101, r8, u0, 0
   55256: 7e 0d 56 0a 80 00    	bitop 0101, r3, r11, 0
   5525c: 52 09 ba 01 00 00    	if_icmp r0l, nueq, u29, 0, 1
   55262: 05 61 2e 0e 27 c6 32 00      	device_load 0, i32, xy, r76_r77, u23_u24, r57, unsigned, lsl 1
   5526a: 05 71 22 0e 37 c6 32 00      	device_load 0, i32, xy, r78_r79, u25_u26, r57, unsigned, lsl 1
   55272: 05 21 26 0e 37 c5 32 00      	device_load 0, i32, xy, r36_r37, u27_u28, r57, unsigned, lsl 1
   5527a: 62 15 00 00 00 00    	mov_imm r5, 0
   55280: 62 f9 00 00 00 00 00 10      	mov_imm r62, 0
   55288: 52 0e 00 00 00 00    	pop_exec r0l, 1
   5528e: 72 25 01 00  	get_sr r9, sr1 (threadgroup_position_in_grid.y)
   55292: 72 1d 00 00  	get_sr r7, sr0 (threadgroup_position_in_grid.x)
   55296: 1e 39 4a 22 27 a8 01 11      	imadd r46, r5, r57, u20
   5529e: 2e 35 00 20 25 05 00 00      	bfi r13, 0, r9, 5
   552a6: 2e b9 00 20 25 1b 00 00      	bfeil r14, 0, r9, 27
   552ae: 12 e9 86 01 00 aa 21 18 10 04	icmpsel ueq, r26, u35, 0, u21, u33
   552b8: 2e a5 80 f5 01 00 00 00      	asr r9, u0, 31
   552c0: 38 00        	wait 0
   552c2: 12 ad 86 01 00 4a e0 1b 40 14	icmpsel ueq, r43, u35, 0, r37, u31
   552cc: 2e 29 00 e0 24 05 00 00      	bfi r10, 0, r7, 5
   552d4: 12 a9 86 01 00 48 c0 1b 40 14	icmpsel ueq, r42, u35, 0, r36, u30
   552de: 2e b1 00 e0 24 1b 00 00      	bfeil r12, 0, r7, 27
   552e6: 2e 9d 82 f5 01 00 00 00      	asr r7, u1, 31
   552ee: 62 4d 00 00 00 00    	mov_imm r19, 0
   552f4: 0e 23 50 0b 02 00 00 00      	isub r8_r9, r8_r9, 32
   552fc: 62 55 00 00 00 00    	mov_imm r21, 0
   55302: 62 51 00 00 00 00    	mov_imm r20, 0
   55308: 62 5d 00 00 00 00    	mov_imm r23, 0
   5530e: 0e 43 4c 0b 02 00 00 00      	isub r16_r17, r6_r7, 32
   55316: 12 19 58 22 25 01 01 30      	icmpsel ult, r6, r12, r9, 1, 0
   5531e: 12 1d 54 02 25 01 01 30      	icmpsel ult, r7, r10, r8, 1, 0
   55326: 62 59 00 00 00 00    	mov_imm r22, 0
   5532c: 1e 3d 84 21 27 80 41 05      	imadd r15, u34, r57, u32
   55334: 12 18 58 22 25 4e c0 04      	icmpsel ueq, r6l, r12, r9, r7l, r6l
   5533c: 12 49 5a 02 26 01 01 30      	icmpsel ult, r18, r13, r16, 1, 0
   55344: 12 c1 86 01 00 5c e0 05 40 14	icmpsel ueq, r48, u35, 0, r46, r15
   5534e: 12 3d 5c 22 26 01 01 30      	icmpsel ult, r15, r14, r17, 1, 0
   55356: 12 1d 4c 00 00 52 80 05      	icmpsel ueq, r7, r6l, 0, r9, r12
   5535e: 12 30 5c 22 26 64 e0 05      	icmpsel ueq, r12l, r14, r17, r18l, r15l
   55366: 2e bd 5c f6 01 00 00 14      	asr r47, r46, 31
   5536e: 2e 95 aa f5 01 00 00 00      	asr r5, u21, 31
   55376: 2e c5 60 f6 01 00 00 14      	asr r49, r48, 31
   5537e: 2e ed 74 f6 01 00 00 00      	asr r27, r26, 31
   55386: 12 19 4c 00 00 50 40 05      	icmpsel ueq, r6, r6l, 0, r8, r10
   5538e: 12 25 58 00 00 62 c0 05      	icmpsel ueq, r9, r12l, 0, r17, r14
   55396: 12 21 58 00 00 60 a0 05      	icmpsel ueq, r8, r12l, 0, r16, r13
   5539e: 62 29 00 00 00 00    	mov_imm r10, 0
   553a4: 62 35 00 00 00 00    	mov_imm r13, 0
   553aa: 62 31 00 00 00 00    	mov_imm r12, 0
   553b0: 62 3d 00 00 00 00    	mov_imm r15, 0
   553b6: 62 39 00 00 00 00    	mov_imm r14, 0
   553bc: 62 45 00 00 00 00    	mov_imm r17, 0
   553c2: 62 41 00 00 00 00    	mov_imm r16, 0
   553c8: 62 49 00 00 00 00    	mov_imm r18, 0
   553ce: 62 65 00 00 00 00    	mov_imm r25, 0
   553d4: 62 61 00 00 00 00    	mov_imm r24, 0
   553da: 62 75 00 00 00 00    	mov_imm r29, 0
   553e0: 62 71 00 00 00 00    	mov_imm r28, 0
   553e6: 62 7d 00 00 00 00    	mov_imm r31, 0
   553ec: 62 79 00 00 00 00    	mov_imm r30, 0
   553f2: 62 85 00 00 00 00 00 10      	mov_imm r33, 0
   553fa: 62 81 00 00 00 00 00 10      	mov_imm r32, 0
   55402: 62 8d 00 00 00 00 00 10      	mov_imm r35, 0
   5540a: 62 89 00 00 00 00 00 10      	mov_imm r34, 0
   55412: 62 a5 00 00 00 00 00 10      	mov_imm r41, 0
   5541a: 62 a1 00 00 00 00 00 10      	mov_imm r40, 0
   55422: 62 b5 00 00 00 00 00 10      	mov_imm r45, 0
   5542a: 62 b1 00 00 00 00 00 10      	mov_imm r44, 0
   55432: 62 cd 00 00 00 00 00 10      	mov_imm r51, 0
   5543a: 62 c9 00 00 00 00 00 10      	mov_imm r50, 0
   55442: 62 d5 00 00 00 00 00 10      	mov_imm r53, 0
   5544a: 62 d1 00 00 00 00 00 10      	mov_imm r52, 0
   55452: 52 c8 84 01 00 00    	if_icmp r0l, sgt, u2, 0, 1
   55458: 20 c0 3c 06 00 00    	jmp_exec_none 0x55a94 <gemm_mma32_f32+0x8ea>
   5545e: 62 dd 00 00 00 00 00 10      	mov_imm r55, 0
   55466: 62 d9 64 00 00 00 00 10      	mov_imm r54, 100
   5546e: 0e 2b 6c 03 35 04 10 00      	iadd r10_r11, r54_r55, r8_r9, lsl 2
   55476: 0e 41 70 82 27 05 00 00      	iadd r16, r56, r60
   5547e: 2e c5 9e f5 01 00 00 00      	asr r17, u15, 31
   55486: 0e 49 76 a2 27 05 00 00      	iadd r18, r59, r61
   5548e: 1e 33 9c 05 66 00 00 00      	imadd r12_r13, u14.sx, r16.sx, 0
   55496: 62 d9 60 00 00 00 00 10      	mov_imm r54, 96
   5549e: 7e 5d 6e 0a 80 04    	bitop 0101, r23, r55, 0
   554a4: 62 59 44 00 00 00    	mov_imm r22, 68
   554aa: 1e 2d 56 e2 19 00 00 00      	imadd r11, r11, u15, 0
   554b2: 7e 7d 6e 0a 80 04    	bitop 0101, r31, r55, 0
   554b8: 1e 53 54 e2 19 00 00 00      	imadd r20_r21, r10, u15, 0
   554c0: 62 79 04 00 00 00    	mov_imm r30, 4
   554c6: 7e 01 6e 0a 80 14    	bitop 0101, r32, r55, 0
   554cc: 7e 09 6e 0a 80 14    	bitop 0101, r34, r55, 0
   554d2: 1e 3d 54 22 26 56 02 00      	imadd r15, r10, r17, r11
   554da: 7e 21 6e 0a 80 14    	bitop 0101, r40, r55, 0
   554e0: 1e 2b 9e 45 66 58 03 00      	imadd r10_r11, u15.sx, r18.sx, r12_r13
   554e8: 0e 55 6a e2 25 00 00 00      	iadd r21, r21, r15
   554f0: 7e 3d 6e 0a 80 04    	bitop 0101, r15, r55, 0
   554f6: 7e 31 6e 0a 80 14    	bitop 0101, r44, r55, 0
   554fc: 0e 33 6c 03 35 04 10 00      	iadd r12_r13, r54_r55, r8_r9, lsl 2
   55504: 7e 49 6e 0a 80 14    	bitop 0101, r50, r55, 0
   5550a: 7e 51 6e 0a 80 14    	bitop 0101, r52, r55, 0
   55510: 7e 05 6e 0a 80 14    	bitop 0101, r33, r55, 0
   55516: 0e 5b 6c 03 35 00 10 00      	iadd r22_r23, r22_r23, r8_r9, lsl 2
   5551e: 7e 0d 6e 0a 80 14    	bitop 0101, r35, r55, 0
   55524: 7e 25 6e 0a 80 14    	bitop 0101, r41, r55, 0
   5552a: 7e 35 6e 0a 80 14    	bitop 0101, r45, r55, 0
   55530: 1e 35 5a e2 19 00 00 00      	imadd r13, r13, u15, 0
   55538: 7e 4d 6e 0a 80 14    	bitop 0101, r51, r55, 0
   5553e: 1e 63 58 e2 19 00 00 00      	imadd r24_r25, r12, u15, 0
   55546: 7e 55 6e 0a 80 14    	bitop 0101, r53, r55, 0
   5554c: 2e b9 9c f5 01 00 00 00      	asr r14, u14, 31
   55554: 1e 31 58 22 26 5a 02 00      	imadd r12, r12, r17, r13
   5555c: 7e 35 6e 0a 80 04    	bitop 0101, r13, r55, 0
   55562: 2e 75 9c c5 25 1b 00 10      	extr r61, u14, r14, 27
   5556a: 0e 65 72 82 25 00 00 00      	iadd r25, r25, r12
   55572: 62 31 40 00 00 00    	mov_imm r12, 64
   55578: 1e 39 6e e2 19 00 00 00      	imadd r14, r23, u15, 0
   55580: 1e 61 7c 22 27 9a 01 15      	imadd r56, r62, r57, u13
   55588: 1e 65 74 22 27 8e 01 15      	imadd r57, r58, r57, u7
   55590: 1e 39 6c 22 26 5c 02 00      	imadd r14, r22, r17, r14
   55598: 2e ad 92 f5 01 00 00 20      	asr r75, u9, 31
   555a0: 2e 71 00 c0 19 05 00 10      	bfi r60, 0, u14, 5
   555a8: 0e 53 68 43 35 00 10 00      	iadd r20_r21, r20_r21, r10_r11, lsl 2
   555b0: 0e 73 58 03 35 00 10 00      	iadd r28_r29, r12_r13, r8_r9, lsl 2
   555b8: 0e 33 58 c3 34 00 10 00      	iadd r12_r13, r12_r13, r6_r7, lsl 2
   555c0: 0e 6b 5c 83 36 18 00 00      	iadd r58_r59, r78_r79, r20_r21
   555c8: 1e 53 6c e2 19 00 00 00      	imadd r20_r21, r22, u15, 0
   555d0: 1e 35 5a 02 19 00 00 00      	imadd r13, r13, u8, 0
   555d8: 0e 5b 70 43 35 00 10 00      	iadd r22_r23, r24_r25, r10_r11, lsl 2
   555e0: 1e 63 78 e2 19 00 00 00      	imadd r24_r25, r28, u15, 0
   555e8: 0e 55 6a c2 25 00 00 00      	iadd r21, r21, r14
   555f0: 1e 39 7a e2 19 00 00 00      	imadd r14, r29, u15, 0
   555f8: 7e 75 6e 0a 80 04    	bitop 0101, r29, r55, 0
   555fe: 0e 53 68 43 35 00 10 00      	iadd r20_r21, r20_r21, r10_r11, lsl 2
   55606: 1e 39 78 22 26 5c 02 00      	imadd r14, r28, r17, r14
   5560e: 62 71 24 00 00 00    	mov_imm r28, 36
   55614: 0e 7b 5c c3 36 18 00 00      	iadd r62_r63, r78_r79, r22_r23
   5561c: 0e 65 72 c2 25 00 00 00      	iadd r25, r25, r14
   55624: 62 39 20 00 00 00    	mov_imm r14, 32
   5562a: 0e 5b 78 03 35 00 10 00      	iadd r22_r23, r28_r29, r8_r9, lsl 2
   55632: 0e 03 5c 83 36 28 00 00      	iadd r64_r65, r78_r79, r20_r21
   5563a: 0e 53 70 43 35 00 10 00      	iadd r20_r21, r24_r25, r10_r11, lsl 2
   55642: 0e 63 5c 03 35 00 10 00      	iadd r24_r25, r14_r15, r8_r9, lsl 2
   5564a: 0e 3b 5c c3 34 00 10 00      	iadd r14_r15, r14_r15, r6_r7, lsl 2
   55652: 1e 4d 6e e2 19 00 00 00      	imadd r19, r23, u15, 0
   5565a: 1e 73 6c e2 19 00 00 00      	imadd r28_r29, r22, u15, 0
   55662: 0e 0b 5c 83 36 28 00 00      	iadd r66_r67, r78_r79, r20_r21
   5566a: 1e 4d 6c 22 26 66 02 00      	imadd r19, r22, r17, r19
   55672: 1e 65 72 e2 19 00 00 00      	imadd r25, r25, u15, 0
   5567a: 0e 5b 7c 03 35 00 10 00      	iadd r22_r23, r30_r31, r8_r9, lsl 2
   55682: 0e 75 7a 62 26 00 00 00      	iadd r29, r29, r19
   5568a: 1e 4d 70 22 26 72 02 00      	imadd r19, r24, r17, r25
   55692: 1e 7b 70 e2 19 00 00 00      	imadd r30_r31, r24, u15, 0
   5569a: 1e 5d 6e e2 19 00 00 00      	imadd r23, r23, u15, 0
   556a2: 1e 63 6c e2 19 00 00 00      	imadd r24_r25, r22, u15, 0
   556aa: 0e 7d 7e 62 26 00 00 00      	iadd r31, r31, r19
   556b2: 1e 4d 6c 22 26 6e 02 00      	imadd r19, r22, r17, r23
   556ba: 0e 5b 78 43 35 00 10 00      	iadd r22_r23, r28_r29, r10_r11, lsl 2
   556c2: 0e 73 7c 43 35 00 10 00      	iadd r28_r29, r30_r31, r10_r11, lsl 2
   556ca: 0e 65 72 62 26 00 00 00      	iadd r25, r25, r19
   556d2: 1e 4d 52 e2 19 00 00 00      	imadd r19, r9, u15, 0
   556da: 0e 53 70 43 35 00 10 00      	iadd r20_r21, r24_r25, r10_r11, lsl 2
   556e2: 0e 13 5c c3 36 28 00 00      	iadd r68_r69, r78_r79, r22_r23
   556ea: 1e 45 50 22 26 66 02 00      	imadd r17, r8, r17, r19
   556f2: 0e 5b 6c c3 34 04 10 00      	iadd r22_r23, r54_r55, r6_r7, lsl 2
   556fa: 7e 59 6e 0a 80 14    	bitop 0101, r54, r55, 0
   55700: 1e 63 90 05 66 00 00 00      	imadd r24_r25, u8.sx, r16.sx, 0
   55708: 2e c1 90 f5 01 00 00 00      	asr r16, u8, 31
   55710: 0e 1b 5c 83 37 28 00 00      	iadd r70_r71, r78_r79, r28_r29
   55718: 1e 4d 6e 02 19 00 00 00      	imadd r19, r23, u8, 0
   55720: 1e 73 6c 02 19 00 00 00      	imadd r28_r29, r22, u8, 0
   55728: 0e 23 5c 83 36 28 00 00      	iadd r72_r73, r78_r79, r20_r21
   55730: 1e 4d 6c 02 26 66 02 00      	imadd r19, r22, r16, r19
   55738: 1e 53 50 e2 19 00 00 00      	imadd r20_r21, r8, u15, 0
   55740: 1e 5b 92 45 66 70 03 00      	imadd r22_r23, u9.sx, r18.sx, r24_r25
   55748: 0e 75 7a 62 26 00 00 00      	iadd r29, r29, r19
   55750: 1e 63 58 02 19 00 00 00      	imadd r24_r25, r12, u8, 0
   55758: 1e 31 58 02 26 5a 02 00      	imadd r12, r12, r16, r13
   55760: 0e 45 6a 22 26 00 00 00      	iadd r17, r21, r17
   55768: 1e 35 4e 02 19 00 00 00      	imadd r13, r7, u8, 0
   55770: 2e 55 68 26 26 1e 00 00      	extr r21, r20, r17, 30
   55778: 0e 65 72 82 25 00 00 00      	iadd r25, r25, r12
   55780: 1e 31 5e 02 19 00 00 00      	imadd r12, r15, u8, 0
   55788: 2e 51 00 80 26 02 00 00      	bfi r20, 0, r20, 2
   55790: 1e 35 4c 02 26 5a 02 00      	imadd r13, r6, r16, r13
   55798: 1e 31 5c 02 26 58 02 00      	imadd r12, r14, r16, r12
   557a0: 0e 4b 78 c3 36 00 10 00      	iadd r18_r19, r28_r29, r22_r23, lsl 2
   557a8: 1e 73 4c 02 19 00 00 00      	imadd r28_r29, r6, u8, 0
   557b0: 1e 7b 5c 02 19 00 00 00      	imadd r30_r31, r14, u8, 0
   557b8: 0e 2b 68 43 35 00 10 00      	iadd r10_r11, r20_r21, r10_r11, lsl 2
   557c0: 0e 3b 70 c3 36 00 10 00      	iadd r14_r15, r24_r25, r22_r23, lsl 2
   557c8: 7e 61 6e 0a 80 04    	bitop 0101, r24, r55, 0
   557ce: 0e 35 7a a2 25 00 00 00      	iadd r13, r29, r13
   557d6: 0e 7d 7e 82 25 00 00 00      	iadd r31, r31, r12
   557de: 7e 65 6e 0a 80 04    	bitop 0101, r25, r55, 0
   557e4: 7e 75 6e 0a 80 04    	bitop 0101, r29, r55, 0
   557ea: 2e 35 78 a6 25 1e 00 00      	extr r13, r28, r13, 30
   557f2: 2e 31 00 80 27 02 00 00      	bfi r12, 0, r28, 2
   557fa: 7e 71 6e 0a 80 04    	bitop 0101, r28, r55, 0
   55800: 0e 53 64 43 35 02 10 00      	iadd r20_r21, r18_r19, r74_r75, lsl 2
   55808: 0e 43 7c c3 36 00 10 00      	iadd r16_r17, r30_r31, r22_r23, lsl 2
   55810: 7e 79 6e 0a 80 04    	bitop 0101, r30, r55, 0
   55816: 7e 7d 6e 0a 80 04    	bitop 0101, r31, r55, 0
   5581c: 0e 3b 5c 43 35 28 00 00      	iadd r78_r79, r78_r79, r10_r11
   55824: 0e 2b 58 c3 36 00 10 00      	iadd r10_r11, r12_r13, r22_r23, lsl 2
   5582c: 7e 59 6e 0a 80 04    	bitop 0101, r22, r55, 0
   55832: 7e 5d 6e 0a 80 04    	bitop 0101, r23, r55, 0
   55838: 0e 33 5c 43 35 02 10 00      	iadd r12_r13, r14_r15, r74_r75, lsl 2
   55840: 0e 43 58 83 36 28 00 00      	iadd r80_r81, r76_r77, r20_r21
   55848: 0e 53 60 43 35 02 10 00      	iadd r20_r21, r16_r17, r74_r75, lsl 2
   55850: 0e 4b 58 43 36 28 00 00      	iadd r82_r83, r76_r77, r18_r19
   55858: 0e 4b 54 43 35 02 10 00      	iadd r18_r19, r10_r11, r74_r75, lsl 2
   55860: 2e 2d 92 65 25 1b 00 22      	extr r75, u9, r75, 27
   55868: 2e 29 00 20 19 05 00 20      	bfi r74, 0, u9, 5
   55870: 0e 53 58 83 35 28 00 00      	iadd r84_r85, r76_r77, r12_r13
   55878: 7e 31 6e 0a 80 04    	bitop 0101, r12, r55, 0
   5587e: 7e 35 6e 0a 80 04    	bitop 0101, r13, r55, 0
   55884: 0e 5b 58 c3 35 28 00 00      	iadd r86_r87, r76_r77, r14_r15
   5588c: 7e 39 6e 0a 80 04    	bitop 0101, r14, r55, 0
   55892: 7e 3d 6e 0a 80 04    	bitop 0101, r15, r55, 0
   55898: 0e 63 58 83 36 28 00 00      	iadd r88_r89, r76_r77, r20_r21
   558a0: 7e 51 6e 0a 80 04    	bitop 0101, r20, r55, 0
   558a6: 7e 55 6e 0a 80 04    	bitop 0101, r21, r55, 0
   558ac: 0e 6b 58 03 36 28 00 00      	iadd r90_r91, r76_r77, r16_r17
   558b4: 7e 41 6e 0a 80 04    	bitop 0101, r16, r55, 0
   558ba: 7e 45 6e 0a 80 04    	bitop 0101, r17, r55, 0
   558c0: 0e 73 58 43 36 28 00 00      	iadd r92_r93, r76_r77, r18_r19
   558c8: 7e 49 6e 0a 80 04    	bitop 0101, r18, r55, 0
   558ce: 7e 4d 6e 0a 80 04    	bitop 0101, r19, r55, 0
   558d4: 0e 33 58 43 35 28 00 00      	iadd r76_r77, r76_r77, r10_r11
   558dc: 7e 29 6e 0a 80 04    	bitop 0101, r10, r55, 0
   558e2: 7e 2d 6e 0a 80 04    	bitop 0101, r11, r55, 0
   558e8: 05 f9 28 04 b7 c2 12 00      	device_load 0, i32, x, r95, r92_r93, r57, signed
   558f0: 05 f1 28 04 97 c2 12 00      	device_load 0, i32, x, r94, r76_r77, r57, signed
   558f8: 05 09 20 44 b7 c3 12 00      	device_load 1, i32, x, r97, r88_r89, r57, signed
   55900: 05 19 00 04 97 c3 12 00      	device_load 0, i32, x, r99, r72_r73, r56, signed
   55908: 05 11 0c 04 97 c3 12 00      	device_load 0, i32, x, r98, r78_r79, r56, signed
   55910: 05 29 08 44 87 c3 12 00      	device_load 1, i32, x, r101, r68_r69, r56, signed
   55918: 05 21 0c 44 87 c3 12 00      	device_load 1, i32, x, r100, r70_r71, r56, signed
   55920: 05 39 00 44 87 c3 12 00      	device_load 1, i32, x, r103, r64_r65, r56, signed
   55928: 05 31 04 44 87 c3 12 00      	device_load 1, i32, x, r102, r66_r67, r56, signed
   55930: 05 49 04 44 77 c3 12 00      	device_load 1, i32, x, r105, r58_r59, r56, signed
   55938: 05 41 0c 44 77 c3 12 00      	device_load 1, i32, x, r104, r62_r63, r56, signed
   55940: 05 01 24 44 b7 c3 12 00      	device_load 1, i32, x, r96, r90_r91, r57, signed
   55948: 05 59 28 44 a7 c3 12 00      	device_load 1, i32, x, r107, r84_r85, r57, signed
   55950: 05 51 2c 44 a7 c3 12 00      	device_load 1, i32, x, r106, r86_r87, r57, signed
   55958: 05 69 20 44 a7 c3 12 00      	device_load 1, i32, x, r109, r80_r81, r57, signed
   55960: 05 61 24 44 a7 c3 12 00      	device_load 1, i32, x, r108, r82_r83, r57, signed
   55968: 0e 5b 6c 83 00 14 00 00      	iadd r54_r55, r54_r55, 8
   55970: 0e 6b 74 83 37 15 00 00      	iadd r58_r59, r58_r59, r60_r61
   55978: 0e 7b 7c 83 37 15 00 00      	iadd r62_r63, r62_r63, r60_r61
   55980: 0e 03 40 83 37 29 00 00      	iadd r64_r65, r64_r65, r60_r61
   55988: 0e 0b 44 83 37 29 00 00      	iadd r66_r67, r66_r67, r60_r61
   55990: 0e 13 48 83 37 29 00 00      	iadd r68_r69, r68_r69, r60_r61
   55998: 0e 1b 4c 83 37 29 00 00      	iadd r70_r71, r70_r71, r60_r61
   559a0: 0e 23 50 83 37 29 00 00      	iadd r72_r73, r72_r73, r60_r61
   559a8: 0e 3b 5c 83 37 29 00 00      	iadd r78_r79, r78_r79, r60_r61
   559b0: 0e 43 60 43 35 2a 00 00      	iadd r80_r81, r80_r81, r74_r75
   559b8: 0e 4b 64 43 35 2a 00 00      	iadd r82_r83, r82_r83, r74_r75
   559c0: 0e 53 68 43 35 2a 00 00      	iadd r84_r85, r84_r85, r74_r75
   559c8: 0e 5b 6c 43 35 2a 00 00      	iadd r86_r87, r86_r87, r74_r75
   559d0: 0e 63 70 43 35 2a 00 00      	iadd r88_r89, r88_r89, r74_r75
   559d8: 0e 6b 74 43 35 2a 00 00      	iadd r90_r91, r90_r91, r74_r75
   559e0: 0e 73 78 43 35 2a 00 00      	iadd r92_r93, r92_r93, r74_r75
   559e8: 0e 33 58 43 35 2a 00 00      	iadd r76_r77, r76_r77, r74_r75
   559f0: 38 00        	wait 0
   559f2: 6f 51 7c 4e 24 68 42 9b      	simd_matrix_fmadd32 r52, r94, r98, r52
   559fa: 38 01        	wait 1
   559fc: 6f 49 7c 8e 24 64 42 9b      	simd_matrix_fmadd32 r50, r94, r100, r50
   55a04: 6f 31 7c ce 24 58 42 9b      	simd_matrix_fmadd32 r44, r94, r102, r44
   55a0c: 6f 21 7c 0e 25 50 42 9b      	simd_matrix_fmadd32 r40, r94, r104, r40
   55a14: 12 f9 6c 42 18 00 11 30 00 24	icmpsel ult, r94, r54, u2, 0, 1
   55a1e: 6f 09 40 4e 24 44 42 9f      	simd_matrix_fmadd32 r34, r96, r98, r34
   55a26: 12 f9 6e 02 00 7c 10 10 80 24	icmpsel ueq, r94, r55, 0, r94, 1
   55a30: 6f 01 40 8e 24 40 42 9f      	simd_matrix_fmadd32 r32, r96, r100, r32
   55a38: 6f 79 40 ce 24 7c 02 8f      	simd_matrix_fmadd32 r30, r96, r102, r30
   55a40: 6f 71 40 0e 25 78 02 8f      	simd_matrix_fmadd32 r28, r96, r104, r28
   55a48: 6f 61 54 4e 24 70 02 8f      	simd_matrix_fmadd32 r24, r106, r98, r24
   55a50: 6f 59 54 8e 24 6c 02 8f      	simd_matrix_fmadd32 r22, r106, r100, r22
   55a58: 6f 51 54 ce 24 68 02 8f      	simd_matrix_fmadd32 r20, r106, r102, r20
   55a60: 6f 49 54 0e 25 64 02 8f      	simd_matrix_fmadd32 r18, r106, r104, r18
   55a68: 6f 41 58 4e 24 60 02 8f      	simd_matrix_fmadd32 r16, r108, r98, r16
   55a70: 6f 39 58 8e 24 5c 02 8f      	simd_matrix_fmadd32 r14, r108, r100, r14
   55a78: 6f 31 58 ce 24 58 02 8f      	simd_matrix_fmadd32 r12, r108, r102, r12
   55a80: 6f 29 58 0e 25 54 02 8f      	simd_matrix_fmadd32 r10, r108, r104, r10
   55a88: 52 0c 7c 02 00 08    	while_icmp r0l, ueq, r94, 0, 1
   55a8e: 00 c0 5a fe ff ff    	jmp_exec_any 0x558e8 <gemm_mma32_f32+0x73e>
   55a94: 52 0e 00 00 00 00    	pop_exec r0l, 1
   55a9a: 0e 59 00 20 24 10 10 00      	iadd r54, 0, r1, lsl 2
   55aa2: 2e 59 6c 42 e4 05 00 14      	bfi r54, r54, r2, 5, mask 0x7
   55aaa: 0e 3b 48 c3 35 15 10 00      	iadd r46_r47, r36_r37, r46_r47, lsl 2
   55ab2: 1e 13 aa 25 64 00 00 10      	imadd r36_r37, u21.sx, r1.sx, 0
   55aba: 0e 6b 4c c3 26 15 00 00      	iadd r58_r59, r38_r39, r54
   55ac2: 05 31 04 05 70 c1 32 00      	device_load 0, i32, xy, r38_r39, r58_r59, 0, signed
   55aca: 52 09 a2 01 00 00    	if_icmp r0l, nueq, u17, 0, 1
   55ad0: 20 c0 96 04 00 00    	jmp_exec_none 0x55f66 <gemm_mma32_f32+0xdbc>
   55ad6: 0e 2b 54 03 36 15 10 00      	iadd r42_r43, r42_r43, r48_r49, lsl 2
   55ade: 1e 41 76 02 25 00 00 10      	imadd r48, r27, r8, 0
   55ae6: 2e 1d 74 66 27 1b 00 20      	extr r71, r26, r27, 27
   55aee: 2e 19 00 40 27 05 00 20      	bfi r70, 0, r26, 5
   55af6: 1e 41 74 22 25 60 42 10      	imadd r48, r26, r9, r48
   55afe: 2e 35 aa a5 24 1b 00 20      	extr r77, u21, r5, 27
   55b06: 2e 31 00 a0 1a 05 00 20      	bfi r76, 0, u21, 5
   55b0e: 1e 5b 74 02 25 00 00 10      	imadd r54_r55, r26, r8, 0
   55b16: 0e 2b 54 c3 34 14 10 00      	iadd r42_r43, r42_r43, r6_r7, lsl 2
   55b1e: 1e 63 74 22 24 00 00 10      	imadd r56_r57, r26, r1, 0
   55b26: 1e 03 50 a2 1a 00 00 20      	imadd r64_r65, r8, u21, 0
   55b2e: 0e 0b 5c c3 34 24 10 00      	iadd r66_r67, r46_r47, r6_r7, lsl 2
   55b36: 0e 5d 6e 02 26 15 00 00      	iadd r55, r55, r48
   55b3e: 62 c1 00 00 00 00 00 10      	mov_imm r48, 0
   55b46: 7e 45 60 0a 80 14    	bitop 0101, r49, r48, 0
   55b4c: 1e 65 76 22 24 72 42 10      	imadd r57, r27, r1, r57
   55b54: 1e 05 52 a2 1a 00 00 00      	imadd r1, r9, u21, 0
   55b5c: 0e 2b 54 c3 36 15 10 00      	iadd r42_r43, r42_r43, r54_r55, lsl 2
   55b64: 38 00        	wait 0
   55b66: 6f 21 64 ce 24 60 42 a5      	simd_matrix_fmadd32 r72, r50, r38, r48
   55b6e: 1e 05 50 a2 24 42 02 00      	imadd r1, r8, r5, r1
   55b76: 6f 41 58 ce 24 60 42 a5      	simd_matrix_fmadd32 r80, r44, r38, r48
   55b7e: 6f 49 7c ce 24 60 42 a1      	simd_matrix_fmadd32 r82, r30, r38, r48
   55b86: 0e 05 42 22 24 28 00 00      	iadd r65, r65, r1
   55b8e: 0e 73 54 03 37 15 10 00      	iadd r60_r61, r42_r43, r56_r57, lsl 2
   55b96: 05 51 04 05 74 c1 32 00      	device_load 0, i32, xy, r42_r43, r58_r59, 64, signed
   55b9e: 05 f1 48 06 70 c1 12 00      	device_load 0, i32, x, r62, r60_r61, r2, unsigned
   55ba6: 0e 5b 78 43 34 14 10 00      	iadd r54_r55, r60_r61, r2_r3, lsl 2
   55bae: 6f 69 68 ce 24 60 42 95      	simd_matrix_fmadd32 r58, r52, r38, r48
   55bb6: 6f 51 78 ce 24 60 42 a1      	simd_matrix_fmadd32 r84, r28, r38, r48
   55bbe: 6f 59 70 ce 24 60 42 a1      	simd_matrix_fmadd32 r86, r24, r38, r48
   55bc6: 0e 63 6c 43 37 14 10 00      	iadd r56_r57, r54_r55, r26_r27, lsl 2
   55bce: 05 f9 00 05 70 c1 12 00      	device_load 0, i32, x, r63, r56_r57, 0, signed
   55bd6: 38 00        	wait 0
   55bd8: 6f 11 7c 4e 25 74 42 a5      	simd_matrix_fmadd32 r68, r62, r42, r58
   55be0: 0e 6b 44 03 34 1a 10 00      	iadd r58_r59, r66_r67, r64_r65, lsl 2
   55be8: 0e 03 78 c3 34 26 00 00      	iadd r64_r65, r60_r61, r70_r71
   55bf0: 0e 0b 74 83 34 25 10 00      	iadd r66_r67, r58_r59, r36_r37, lsl 2
   55bf8: 0e 6b 40 43 34 18 10 00      	iadd r58_r59, r64_r65, r2_r3, lsl 2
   55c00: 0e 2b 40 c3 34 2a 00 00      	iadd r74_r75, r64_r65, r70_r71
   55c08: 0e 7b 44 43 34 18 10 00      	iadd r62_r63, r66_r67, r2_r3, lsl 2
   55c10: 0e 73 74 43 37 14 10 00      	iadd r60_r61, r58_r59, r26_r27, lsl 2
   55c18: 0e 3b 44 83 35 2a 00 00      	iadd r78_r79, r66_r67, r76_r77
   55c20: 45 21 44 06 80 c2 12 00      	device_store 0, i32, x, r68, r66_r67, r2, unsigned
   55c28: 45 29 8c 04 70 c2 12 00      	device_store 0, i32, x, r69, r62_r63, r4, signed
   55c30: 05 21 40 06 80 c2 12 00      	device_load 0, i32, x, r68, r64_r65, r2, unsigned
   55c38: 05 29 08 05 70 c2 12 00      	device_load 0, i32, x, r69, r60_r61, 0, signed
   55c40: 38 00        	wait 0
   55c42: 6f 21 48 4e 25 50 82 a9      	simd_matrix_fmadd32 r72, r68, r42, r72
   55c4a: 0e 13 5c 43 34 28 10 00      	iadd r68_r69, r78_r79, r2_r3, lsl 2
   55c52: 45 41 4c 06 90 c2 12 00      	device_store 0, i32, x, r72, r78_r79, r2, unsigned
   55c5a: 45 49 88 04 80 c2 12 00      	device_store 0, i32, x, r73, r68_r69, r4, signed
   55c62: 05 41 44 06 90 c2 12 00      	device_load 0, i32, x, r72, r74_r75, r2, unsigned
   55c6a: 0e 03 54 43 34 28 10 00      	iadd r64_r65, r74_r75, r2_r3, lsl 2
   55c72: 0e 3b 5c 83 35 2a 00 00      	iadd r78_r79, r78_r79, r76_r77
   55c7a: 0e 0b 40 43 37 28 10 00      	iadd r66_r67, r64_r65, r26_r27, lsl 2
   55c82: 0e 33 5c 83 35 2a 00 00      	iadd r76_r77, r78_r79, r76_r77
   55c8a: 05 49 04 05 80 c2 12 00      	device_load 0, i32, x, r73, r66_r67, 0, signed
   55c92: 38 00        	wait 0
   55c94: 6f 21 50 4e 25 60 82 a9      	simd_matrix_fmadd32 r72, r72, r42, r80
   55c9c: 0e 43 54 c3 34 2a 00 00      	iadd r80_r81, r74_r75, r70_r71
   55ca4: 0e 2b 5c 43 34 28 10 00      	iadd r74_r75, r78_r79, r2_r3, lsl 2
   55cac: 0e 1b 60 43 34 28 10 00      	iadd r70_r71, r80_r81, r2_r3, lsl 2
   55cb4: 0e 6b 4c 43 37 08 10 00      	iadd r26_r27, r70_r71, r26_r27, lsl 2
   55cbc: 45 41 4c 06 90 c2 12 00      	device_store 0, i32, x, r72, r78_r79, r2, unsigned
   55cc4: 45 49 84 04 90 c2 12 00      	device_store 0, i32, x, r73, r74_r75, r4, signed
   55ccc: 05 41 40 06 a0 c2 12 00      	device_load 0, i32, x, r72, r80_r81, r2, unsigned
   55cd4: 05 49 04 05 30 c2 12 00      	device_load 0, i32, x, r73, r26_r27, 0, signed
   55cdc: 6f 41 50 ce 24 60 42 a5      	simd_matrix_fmadd32 r80, r40, r38, r48
   55ce4: 6f 39 44 ce 24 60 42 a5      	simd_matrix_fmadd32 r78, r34, r38, r48
   55cec: 38 00        	wait 0
   55cee: 6f 41 50 4e 25 60 82 a9      	simd_matrix_fmadd32 r80, r72, r42, r80
   55cf6: 0e 23 58 43 34 28 10 00      	iadd r72_r73, r76_r77, r2_r3, lsl 2
   55cfe: 45 81 48 06 90 c2 12 00      	device_store 0, i32, x, r80, r76_r77, r2, unsigned
   55d06: 45 89 80 04 90 c2 12 00      	device_store 0, i32, x, r81, r72_r73, r4, signed
   55d0e: 05 69 80 05 70 c2 12 00      	device_load 0, i32, x, r77, r56_r57, 8, signed
   55d16: 05 61 8c 05 60 c2 12 00      	device_load 0, i32, x, r76, r54_r55, 8, signed
   55d1e: 6f 41 40 ce 24 60 42 a5      	simd_matrix_fmadd32 r80, r32, r38, r48
   55d26: 38 00        	wait 0
   55d28: 6f 39 58 4e 25 5c 82 a9      	simd_matrix_fmadd32 r78, r76, r42, r78
   55d30: 0e 33 7c 83 34 24 10 00      	iadd r76_r77, r62_r63, r4_r5, lsl 2
   55d38: 45 71 8c 05 70 c2 12 00      	device_store 0, i32, x, r78, r62_r63, 8, signed
   55d40: 45 79 88 05 90 c2 12 00      	device_store 0, i32, x, r79, r76_r77, 8, signed
   55d48: 05 79 88 05 70 c2 12 00      	device_load 0, i32, x, r79, r60_r61, 8, signed
   55d50: 05 71 84 05 70 c2 12 00      	device_load 0, i32, x, r78, r58_r59, 8, signed
   55d58: 38 00        	wait 0
   55d5a: 6f 41 5c 4e 25 60 82 a9      	simd_matrix_fmadd32 r80, r78, r42, r80
   55d62: 0e 3b 48 83 34 28 10 00      	iadd r78_r79, r68_r69, r4_r5, lsl 2
   55d6a: 45 81 88 05 80 c2 12 00      	device_store 0, i32, x, r80, r68_r69, 8, signed
   55d72: 45 89 8c 05 90 c2 12 00      	device_store 0, i32, x, r81, r78_r79, 8, signed
   55d7a: 05 89 84 05 80 c2 12 00      	device_load 0, i32, x, r81, r66_r67, 8, signed
   55d82: 05 81 80 05 80 c2 12 00      	device_load 0, i32, x, r80, r64_r65, 8, signed
   55d8a: 38 00        	wait 0
   55d8c: 6f 49 60 4e 25 64 82 a9      	simd_matrix_fmadd32 r82, r80, r42, r82
   55d94: 0e 43 54 83 34 28 10 00      	iadd r80_r81, r74_r75, r4_r5, lsl 2
   55d9c: 45 91 84 05 90 c2 12 00      	device_store 0, i32, x, r82, r74_r75, 8, signed
   55da4: 45 99 80 05 a0 c2 12 00      	device_store 0, i32, x, r83, r80_r81, 8, signed
   55dac: 05 99 84 05 30 c2 12 00      	device_load 0, i32, x, r83, r26_r27, 8, signed
   55db4: 05 91 8c 05 80 c2 12 00      	device_load 0, i32, x, r82, r70_r71, 8, signed
   55dbc: 38 00        	wait 0
   55dbe: 6f 51 64 4e 25 68 82 a9      	simd_matrix_fmadd32 r84, r82, r42, r84
   55dc6: 0e 4b 50 83 34 28 10 00      	iadd r82_r83, r72_r73, r4_r5, lsl 2
   55dce: 45 a1 80 05 90 c2 12 00      	device_store 0, i32, x, r84, r72_r73, 8, signed
   55dd6: 45 a9 84 05 a0 c2 12 00      	device_store 0, i32, x, r85, r82_r83, 8, signed
   55dde: 05 a9 00 05 71 c2 12 00      	device_load 0, i32, x, r85, r56_r57, 16, signed
   55de6: 05 a1 0c 05 61 c2 12 00      	device_load 0, i32, x, r84, r54_r55, 16, signed
   55dee: 38 00        	wait 0
   55df0: 6f 51 68 4e 25 6c 82 a9      	simd_matrix_fmadd32 r84, r84, r42, r86
   55df8: 6f 59 6c ce 24 60 42 a1      	simd_matrix_fmadd32 r86, r22, r38, r48
   55e00: 45 a1 0c 05 71 c2 12 00      	device_store 0, i32, x, r84, r62_r63, 16, signed
   55e08: 45 a9 08 05 91 c2 12 00      	device_store 0, i32, x, r85, r76_r77, 16, signed
   55e10: 05 a9 08 05 71 c2 12 00      	device_load 0, i32, x, r85, r60_r61, 16, signed
   55e18: 05 a1 04 05 71 c2 12 00      	device_load 0, i32, x, r84, r58_r59, 16, signed
   55e20: 38 00        	wait 0
   55e22: 6f 51 68 4e 25 6c 82 a9      	simd_matrix_fmadd32 r84, r84, r42, r86
   55e2a: 6f 59 68 ce 24 60 42 a1      	simd_matrix_fmadd32 r86, r20, r38, r48
   55e32: 45 a1 08 05 81 c2 12 00      	device_store 0, i32, x, r84, r68_r69, 16, signed
   55e3a: 45 a9 0c 05 91 c2 12 00      	device_store 0, i32, x, r85, r78_r79, 16, signed
   55e42: 05 a9 04 05 81 c2 12 00      	device_load 0, i32, x, r85, r66_r67, 16, signed
   55e4a: 05 a1 00 05 81 c2 12 00      	device_load 0, i32, x, r84, r64_r65, 16, signed
   55e52: 38 00        	wait 0
   55e54: 6f 51 68 4e 25 6c 82 a9      	simd_matrix_fmadd32 r84, r84, r42, r86
   55e5c: 6f 59 64 ce 24 60 42 a1      	simd_matrix_fmadd32 r86, r18, r38, r48
   55e64: 45 a1 04 05 91 c2 12 00      	device_store 0, i32, x, r84, r74_r75, 16, signed
   55e6c: 45 a9 00 05 a1 c2 12 00      	device_store 0, i32, x, r85, r80_r81, 16, signed
   55e74: 05 a9 04 05 31 c2 12 00      	device_load 0, i32, x, r85, r26_r27, 16, signed
   55e7c: 05 a1 0c 05 81 c2 12 00      	device_load 0, i32, x, r84, r70_r71, 16, signed
   55e84: 38 00        	wait 0
   55e86: 6f 51 68 4e 25 6c 82 a9      	simd_matrix_fmadd32 r84, r84, r42, r86
   55e8e: 45 a1 00 05 91 c2 12 00      	device_store 0, i32, x, r84, r72_r73, 16, signed
   55e96: 45 a9 04 05 a1 c2 12 00      	device_store 0, i32, x, r85, r82_r83, 16, signed
   55e9e: 05 c9 80 05 71 c1 12 00      	device_load 0, i32, x, r57, r56_r57, 24, signed
   55ea6: 05 c1 8c 05 61 c1 12 00      	device_load 0, i32, x, r56, r54_r55, 24, signed
   55eae: 6f 59 60 ce 24 60 42 91      	simd_matrix_fmadd32 r54, r16, r38, r48
   55eb6: 38 00        	wait 0
   55eb8: 6f 59 70 4e 25 6c 42 95      	simd_matrix_fmadd32 r54, r56, r42, r54
   55ec0: 45 b1 8c 05 71 c1 12 00      	device_store 0, i32, x, r54, r62_r63, 24, signed
   55ec8: 45 b9 88 05 91 c1 12 00      	device_store 0, i32, x, r55, r76_r77, 24, signed
   55ed0: 05 b9 88 05 71 c1 12 00      	device_load 0, i32, x, r55, r60_r61, 24, signed
   55ed8: 05 b1 84 05 71 c1 12 00      	device_load 0, i32, x, r54, r58_r59, 24, signed
   55ee0: 6f 61 5c ce 24 60 42 91      	simd_matrix_fmadd32 r56, r14, r38, r48
   55ee8: 38 00        	wait 0
   55eea: 6f 59 6c 4e 25 70 42 95      	simd_matrix_fmadd32 r54, r54, r42, r56
   55ef2: 6f 61 58 ce 24 60 42 91      	simd_matrix_fmadd32 r56, r12, r38, r48
   55efa: 6f 41 54 ce 24 60 42 91      	simd_matrix_fmadd32 r48, r10, r38, r48
   55f02: 45 b1 88 05 81 c1 12 00      	device_store 0, i32, x, r54, r68_r69, 24, signed
   55f0a: 45 b9 8c 05 91 c1 12 00      	device_store 0, i32, x, r55, r78_r79, 24, signed
   55f12: 05 b9 84 05 81 c1 12 00      	device_load 0, i32, x, r55, r66_r67, 24, signed
   55f1a: 05 b1 80 05 81 c1 12 00      	device_load 0, i32, x, r54, r64_r65, 24, signed
   55f22: 38 00        	wait 0
   55f24: 6f 59 6c 4e 25 70 42 95      	simd_matrix_fmadd32 r54, r54, r42, r56
   55f2c: 45 b1 84 05 91 c1 12 00      	device_store 0, i32, x, r54, r74_r75, 24, signed
   55f34: 45 b9 80 05 a1 c1 12 00      	device_store 0, i32, x, r55, r80_r81, 24, signed
   55f3c: 05 d9 84 05 31 c0 12 00      	device_load 0, i32, x, r27, r26_r27, 24, signed
   55f44: 05 d1 8c 05 81 c0 12 00      	device_load 0, i32, x, r26, r70_r71, 24, signed
   55f4c: 38 00        	wait 0
   55f4e: 6f 69 74 4e 25 60 42 81      	simd_matrix_fmadd32 r26, r26, r42, r48
   55f56: 45 d1 80 05 91 c0 12 00      	device_store 0, i32, x, r26, r72_r73, 24, signed
   55f5e: 45 d9 84 05 a1 c0 12 00      	device_store 0, i32, x, r27, r82_r83, 24, signed
   55f66: 42 0a 00 00 00 00    	else_fcmp r0l, eq, 0.0, 0.0, 1
   55f6c: 38 00        	wait 0
   55f6e: 20 c0 32 02 00 00    	jmp_exec_none 0x561a0 <gemm_mma32_f32+0xff6>
   55f74: 62 69 00 00 00 00    	mov_imm r26, 0
   55f7a: 1e 05 52 a2 1a 00 00 00      	imadd r1, r9, u21, 0
   55f82: 7e 6d 74 0a 80 00    	bitop 0101, r27, r26, 0
   55f88: 0e 1b 5c c3 34 04 10 00      	iadd r6_r7, r46_r47, r6_r7, lsl 2
   55f90: 1e 05 50 a2 24 42 02 00      	imadd r1, r8, r5, r1
   55f98: 1e 23 50 a2 1a 00 00 00      	imadd r8_r9, r8, u21, 0
   55fa0: 6f 29 68 ce 24 74 02 95      	simd_matrix_fmadd32 r42, r52, r38, r26
   55fa8: 6f 41 64 ce 24 74 02 95      	simd_matrix_fmadd32 r48, r50, r38, r26
   55fb0: 2e 4d aa a5 24 1b 00 10      	extr r51, u21, r5, 27
   55fb8: 2e 49 00 a0 1a 05 00 10      	bfi r50, 0, u21, 5
   55fc0: 0e 25 52 22 24 00 00 00      	iadd r9, r9, r1
   55fc8: 6f 51 58 ce 24 74 02 95      	simd_matrix_fmadd32 r52, r44, r38, r26
   55fd0: 0e 1b 4c 03 35 00 10 00      	iadd r6_r7, r6_r7, r8_r9, lsl 2
   55fd8: 6f 21 50 ce 24 74 02 95      	simd_matrix_fmadd32 r40, r40, r38, r26
   55fe0: 0e 13 4c 83 34 11 10 00      	iadd r36_r37, r6_r7, r36_r37, lsl 2
   55fe8: 0e 1b 48 43 34 04 10 00      	iadd r6_r7, r36_r37, r2_r3, lsl 2
   55ff0: 45 51 48 06 40 c1 12 00      	device_store 0, i32, x, r42, r36_r37, r2, unsigned
   55ff8: 45 59 8c 04 00 c1 12 00      	device_store 0, i32, x, r43, r6_r7, r4, signed
   56000: 0e 13 48 43 36 15 00 00      	iadd r36_r37, r36_r37, r50_r51
   56008: 0e 23 4c 83 34 00 10 00      	iadd r8_r9, r6_r7, r4_r5, lsl 2
   56010: 0e 2b 48 43 34 14 10 00      	iadd r42_r43, r36_r37, r2_r3, lsl 2
   56018: 45 81 48 06 40 c1 12 00      	device_store 0, i32, x, r48, r36_r37, r2, unsigned
   56020: 45 89 84 04 50 c1 12 00      	device_store 0, i32, x, r49, r42_r43, r4, signed
   56028: 0e 13 48 43 36 15 00 00      	iadd r36_r37, r36_r37, r50_r51
   56030: 0e 3b 54 83 34 14 10 00      	iadd r46_r47, r42_r43, r4_r5, lsl 2
   56038: 0e 4b 48 43 36 15 00 00      	iadd r50_r51, r36_r37, r50_r51
   56040: 0e 33 48 43 34 14 10 00      	iadd r44_r45, r36_r37, r2_r3, lsl 2
   56048: 45 a1 48 06 40 c1 12 00      	device_store 0, i32, x, r52, r36_r37, r2, unsigned
   56050: 45 a9 88 04 50 c1 12 00      	device_store 0, i32, x, r53, r44_r45, r4, signed
   56058: 45 41 44 06 60 c1 12 00      	device_store 0, i32, x, r40, r50_r51, r2, unsigned
   56060: 0e 13 64 43 34 14 10 00      	iadd r36_r37, r50_r51, r2_r3, lsl 2
   56068: 0e 43 58 83 34 14 10 00      	iadd r48_r49, r44_r45, r4_r5, lsl 2
   56070: 45 49 88 04 40 c1 12 00      	device_store 0, i32, x, r41, r36_r37, r4, signed
   56078: 0e 0b 48 83 34 04 10 00      	iadd r2_r3, r36_r37, r4_r5, lsl 2
   56080: 6f 11 44 ce 24 74 02 85      	simd_matrix_fmadd32 r4, r34, r38, r26
   56088: 45 21 8c 05 00 c0 12 00      	device_store 0, i32, x, r4, r6_r7, 8, signed
   56090: 45 29 80 05 10 c0 12 00      	device_store 0, i32, x, r5, r8_r9, 8, signed
   56098: 6f 11 40 ce 24 74 02 85      	simd_matrix_fmadd32 r4, r32, r38, r26
   560a0: 45 21 84 05 50 c0 12 00      	device_store 0, i32, x, r4, r42_r43, 8, signed
   560a8: 45 29 8c 05 50 c0 12 00      	device_store 0, i32, x, r5, r46_r47, 8, signed
   560b0: 6f 11 7c ce 24 74 02 81      	simd_matrix_fmadd32 r4, r30, r38, r26
   560b8: 45 21 88 05 50 c0 12 00      	device_store 0, i32, x, r4, r44_r45, 8, signed
   560c0: 45 29 80 05 60 c0 12 00      	device_store 0, i32, x, r5, r48_r49, 8, signed
   560c8: 6f 11 78 ce 24 74 02 81      	simd_matrix_fmadd32 r4, r28, r38, r26
   560d0: 45 21 88 05 40 c0 12 00      	device_store 0, i32, x, r4, r36_r37, 8, signed
   560d8: 45 29 84 05 00 c0 12 00      	device_store 0, i32, x, r5, r2_r3, 8, signed
   560e0: 6f 11 70 ce 24 74 02 81      	simd_matrix_fmadd32 r4, r24, r38, r26
   560e8: 45 21 0c 05 01 c0 12 00      	device_store 0, i32, x, r4, r6_r7, 16, signed
   560f0: 45 29 00 05 11 c0 12 00      	device_store 0, i32, x, r5, r8_r9, 16, signed
   560f8: 6f 11 6c ce 24 74 02 81      	simd_matrix_fmadd32 r4, r22, r38, r26
   56100: 45 21 04 05 51 c0 12 00      	device_store 0, i32, x, r4, r42_r43, 16, signed
   56108: 45 29 0c 05 51 c0 12 00      	device_store 0, i32, x, r5, r46_r47, 16, signed
   56110: 6f 11 68 ce 24 74 02 81      	simd_matrix_fmadd32 r4, r20, r38, r26
   56118: 45 21 08 05 51 c0 12 00      	device_store 0, i32, x, r4, r44_r45, 16, signed
   56120: 45 29 00 05 61 c0 12 00      	device_store 0, i32, x, r5, r48_r49, 16, signed
   56128: 6f 11 64 ce 24 74 02 81      	simd_matrix_fmadd32 r4, r18, r38, r26
   56130: 45 21 08 05 41 c0 12 00      	device_store 0, i32, x, r4, r36_r37, 16, signed
   56138: 45 29 04 05 01 c0 12 00      	device_store 0, i32, x, r5, r2_r3, 16, signed
   56140: 6f 11 60 ce 24 74 02 81      	simd_matrix_fmadd32 r4, r16, r38, r26
   56148: 45 21 8c 05 01 c0 12 00      	device_store 0, i32, x, r4, r6_r7, 24, signed
   56150: 45 29 80 05 11 c0 12 00      	device_store 0, i32, x, r5, r8_r9, 24, signed
   56158: 6f 11 5c ce 24 74 02 81      	simd_matrix_fmadd32 r4, r14, r38, r26
   56160: 45 21 84 05 51 c0 12 00      	device_store 0, i32, x, r4, r42_r43, 24, signed
   56168: 45 29 8c 05 51 c0 12 00      	device_store 0, i32, x, r5, r46_r47, 24, signed
   56170: 6f 11 58 ce 24 74 02 81      	simd_matrix_fmadd32 r4, r12, r38, r26
   56178: 45 21 88 05 51 c0 12 00      	device_store 0, i32, x, r4, r44_r45, 24, signed
   56180: 45 29 80 05 61 c0 12 00      	device_store 0, i32, x, r5, r48_r49, 24, signed
   56188: 6f 11 54 ce 24 74 02 81      	simd_matrix_fmadd32 r4, r10, r38, r26
   56190: 45 21 88 05 41 c0 12 00      	device_store 0, i32, x, r4, r36_r37, 24, signed
   56198: 45 29 84 05 01 c0 12 00      	device_store 0, i32, x, r5, r2_r3, 24, signed
   561a0: 52 0e 00 00 00 00    	pop_exec r0l, 1
   561a6: 88 00        	stop
   561a8: 08 00        	trap
   561aa: 08 00        	trap
   561ac: 08 00        	trap
   561ae: 08 00        	trap
   561b0: 08 00        	trap
   561b2: 08 00        	trap
   561b4: 08 00        	trap
   561b6: 08 00        	trap
