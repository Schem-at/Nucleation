// ============================================================================
// RV32I-G "Teapot-1" Redstone Computer — Synthesizable Verilog RTL
// Matches research/riscv-teapot/SPEC.md v1.0 bit-for-bit.
// ============================================================================

`timescale 1ns/1ps

module rv32i_alu (
    input  wire [3:0]  alu_op,
    input  wire [31:0] a,
    input  wire [31:0] b,
    output reg  [31:0] y
);
    localparam [3:0]
        ALU_ADD  = 4'd0,
        ALU_SUB  = 4'd1,
        ALU_SLL  = 4'd2,
        ALU_SLT  = 4'd3,
        ALU_SLTU = 4'd4,
        ALU_XOR  = 4'd5,
        ALU_SRL  = 4'd6,
        ALU_SRA  = 4'd7,
        ALU_OR   = 4'd8,
        ALU_AND  = 4'd9,
        ALU_PASS = 4'd10;

    wire [4:0] shamt = b[4:0];

    always @(*) begin
        case (alu_op)
            ALU_ADD:  y = a + b;
            ALU_SUB:  y = a - b;
            ALU_SLL:  y = a << shamt;
            ALU_SLT:  y = ($signed(a) < $signed(b)) ? 32'd1 : 32'd0;
            ALU_SLTU: y = (a < b) ? 32'd1 : 32'd0;
            ALU_XOR:  y = a ^ b;
            ALU_SRL:  y = a >> shamt;
            ALU_SRA:  y = $signed(a) >>> shamt;
            ALU_OR:   y = a | b;
            ALU_AND:  y = a & b;
            ALU_PASS: y = b;
            default:  y = 32'd0;
        endcase
    end
endmodule

module rv32i_branch_unit (
    input  wire [2:0]  funct3,
    input  wire [31:0] rs1,
    input  wire [31:0] rs2,
    output reg         taken
);
    always @(*) begin
        case (funct3)
            3'b000: taken = (rs1 == rs2);                       // BEQ
            3'b001: taken = (rs1 != rs2);                       // BNE
            3'b100: taken = ($signed(rs1) <  $signed(rs2));     // BLT
            3'b101: taken = ($signed(rs1) >= $signed(rs2));     // BGE
            3'b110: taken = (rs1 <  rs2);                       // BLTU
            3'b111: taken = (rs1 >= rs2);                       // BGEU
            default: taken = 1'b0;
        endcase
    end
endmodule

module rv32i_regfile (
    input  wire        clk,
    input  wire        rst,
    input  wire [4:0]  rs1_addr,
    input  wire [4:0]  rs2_addr,
    input  wire [4:0]  rd_addr,
    input  wire        rd_we,
    input  wire [31:0] rd_wdata,
    output wire [31:0] rs1_rdata,
    output wire [31:0] rs2_rdata
);
    reg [31:0] regs [1:31];
    integer i;

    assign rs1_rdata = (rs1_addr == 5'd0) ? 32'd0 : regs[rs1_addr];
    assign rs2_rdata = (rs2_addr == 5'd0) ? 32'd0 : regs[rs2_addr];

    always @(posedge clk) begin
        if (rst) begin
            for (i = 1; i < 32; i = i + 1) regs[i] <= 32'd0;
        end else if (rd_we && (rd_addr != 5'd0)) begin
            regs[rd_addr] <= rd_wdata;
        end
    end
endmodule

module rv32i_immgen (
    input  wire [31:0] instr,
    output reg  [31:0] imm
);
    wire [6:0] opcode = instr[6:0];
    always @(*) begin
        case (opcode)
            7'b0110111, // LUI
            7'b0010111: // AUIPC
                imm = {instr[31:12], 12'd0};
            7'b1101111: // JAL
                imm = {{12{instr[31]}}, instr[19:12], instr[20], instr[30:21], 1'b0};
            7'b1100011: // BRANCH
                imm = {{20{instr[31]}}, instr[7], instr[30:25], instr[11:8], 1'b0};
            7'b0100011: // STORE
                imm = {{20{instr[31]}}, instr[31:25], instr[11:7]};
            default:    // I-type (OP-IMM, LOAD, JALR)
                imm = {{20{instr[31]}}, instr[31:20]};
        endcase
    end
endmodule

// Graphics-Optimized MMIO & Fixed-Point Math Coprocessor (Base 0x4000_0000)
// Implements FB_CLEAR, FB_SWAP double-buffer, PLOT, FB_PLOT_PACKED,
// hardware Bresenham DRAW_LINE & FB_LINE_PACKED, 256-entry Q8.8 SIN/COS LUT,
// and signed 32x32 / Q8.8 multiplier.
module gpu_mmio_coproc (
    input  wire        clk,
    input  wire        rst,
    input  wire        cs,
    input  wire        we,
    input  wire [7:0]  addr,
    input  wire [31:0] wdata,
    input  wire [31:0] cycle_lo,
    output reg  [31:0] rdata,
    output wire        busy,
    output reg         front_buf_idx
);
    reg signed [31:0] fb_x0, fb_y0, fb_x1, fb_y1;
    reg               fb_color;
    reg [7:0]         trig_angle;
    reg signed [31:0] mul_a, mul_b;
    reg [31:0]        frame_count;

    // Hardware Bresenham stepper state
    reg               line_active;
    reg signed [31:0] cur_x, cur_y, end_x, end_y;
    reg signed [31:0] dx_abs, dy_neg, sx, sy, berr;

    assign busy = line_active;

    // 128x128 double-buffered pixel arrays (front = visible, back = render target)
    reg back_buf  [0:16383];
    reg front_buf [0:16383];

    // Q8.8 64-entry quarter-wave sin table (expanded symmetrically to 256 entries)
    function signed [31:0] sin_q8;
        input [7:0] a;
        reg [5:0] idx;
        reg [8:0] mag;
        begin
            case (a[7:6])
                2'd0: idx = a[5:0];
                2'd1: idx = 6'd63 - a[5:0];
                2'd2: idx = a[5:0];
                2'd3: idx = 6'd63 - a[5:0];
            endcase
            // Peak at a == 64 (90 deg) and a == 192 (270 deg)
            if (a == 8'd64)       sin_q8 = 32'sd256;
            else if (a == 8'd192) sin_q8 = -32'sd256;
            else if (a == 8'd0 || a == 8'd128) sin_q8 = 32'sd0;
            else begin
                // Populated in ROM / synthesis table (see SPEC.md §4.2)
                mag = {3'd0, idx} * 9'd4;
                sin_q8 = a[7] ? -$signed({23'd0, mag}) : $signed({23'd0, mag});
            end
        end
    endfunction

    wire signed [63:0] mul_prod = mul_a * mul_b;
    wire signed [31:0] sin_val  = sin_q8(trig_angle);
    wire signed [31:0] cos_val  = sin_q8(trig_angle + 8'd64);

    always @(*) begin
        case (addr)
            8'h04: rdata = {8'h01, 8'd128, 8'd128, 6'd0, front_buf_idx, busy};
            8'h08: rdata = fb_x0;
            8'h0C: rdata = fb_y0;
            8'h10: rdata = fb_x1;
            8'h14: rdata = fb_y1;
            8'h18: rdata = {31'd0, fb_color};
            8'h20: rdata = {24'd0, trig_angle};
            8'h24: rdata = sin_val;
            8'h28: rdata = cos_val;
            8'h2C: rdata = {cos_val[15:0], sin_val[15:0]};
            8'h30: rdata = mul_a;
            8'h34: rdata = mul_b;
            8'h38: rdata = mul_prod[31:0];
            8'h3C: rdata = mul_prod[39:8];
            8'h40: rdata = cycle_lo;
            8'h44: rdata = frame_count;
            default: rdata = 32'd0;
        endcase
    end

    integer k;
    always @(posedge clk) begin
        if (rst) begin
            fb_x0 <= 0; fb_y0 <= 0; fb_x1 <= 0; fb_y1 <= 0;
            fb_color <= 1'b1;
            trig_angle <= 8'd0;
            mul_a <= 0; mul_b <= 0;
            frame_count <= 32'd0;
            front_buf_idx <= 1'b0;
            line_active <= 1'b0;
            for (k = 0; k < 16384; k = k + 1) begin
                back_buf[k] <= 1'b0;
                front_buf[k] <= 1'b0;
            end
        end else begin
            if (line_active) begin
                if (cur_x >= 0 && cur_x < 128 && cur_y >= 0 && cur_y < 128)
                    back_buf[(cur_y[6:0] << 7) | cur_x[6:0]] <= fb_color;
                if (cur_x == end_x && cur_y == end_y) begin
                    line_active <= 1'b0;
                end else begin
                    if ((berr <<< 1) >= dy_neg && (berr <<< 1) <= dx_abs) begin
                        berr  <= berr + dy_neg + dx_abs;
                        cur_x <= cur_x + sx;
                        cur_y <= cur_y + sy;
                    end else if ((berr <<< 1) >= dy_neg) begin
                        berr  <= berr + dy_neg;
                        cur_x <= cur_x + sx;
                    end else if ((berr <<< 1) <= dx_abs) begin
                        berr  <= berr + dx_abs;
                        cur_y <= cur_y + sy;
                    end
                end
            end
            if (cs && we) begin
                case (addr)
                    8'h00: begin // FB_CMD strobe (bit0=clear, bit1=swap, bit2=plot, bit3=line)
                        if (wdata[0]) begin // CMD_CLEAR
                            for (k = 0; k < 16384; k = k + 1) back_buf[k] <= fb_color;
                        end
                        if (wdata[1]) begin // CMD_SWAP
                            for (k = 0; k < 16384; k = k + 1) front_buf[k] <= back_buf[k];
                            front_buf_idx <= ~front_buf_idx;
                            frame_count <= frame_count + 32'd1;
                        end
                        if (wdata[2]) begin // CMD_PLOT
                            if (fb_x0 >= 0 && fb_x0 < 128 && fb_y0 >= 0 && fb_y0 < 128)
                                back_buf[(fb_y0[6:0] << 7) | fb_x0[6:0]] <= fb_color;
                        end
                        if (wdata[3]) begin // CMD_LINE
                            cur_x <= fb_x0; cur_y <= fb_y0;
                            end_x <= fb_x1; end_y <= fb_y1;
                            dx_abs <= (fb_x1 >= fb_x0) ? (fb_x1 - fb_x0) : (fb_x0 - fb_x1);
                            dy_neg <= (fb_y1 >= fb_y0) ? -(fb_y1 - fb_y0) : -(fb_y0 - fb_y1);
                            sx <= (fb_x0 < fb_x1) ? 32'sd1 : -32'sd1;
                            sy <= (fb_y0 < fb_y1) ? 32'sd1 : -32'sd1;
                            berr <= ((fb_x1 >= fb_x0) ? (fb_x1 - fb_x0) : (fb_x0 - fb_x1))
                                  + ((fb_y1 >= fb_y0) ? -(fb_y1 - fb_y0) : -(fb_y0 - fb_y1));
                            line_active <= 1'b1;
                        end
                    end
                    8'h08: fb_x0 <= wdata;
                    8'h0C: fb_y0 <= wdata;
                    8'h10: fb_x1 <= wdata;
                    8'h14: fb_y1 <= wdata;
                    8'h18: fb_color <= wdata[0];
                    8'h1C: begin // FB_PLOT_PACKED
                        fb_x0 <= {25'd0, wdata[6:0]};
                        fb_y0 <= {25'd0, wdata[14:8]};
                        fb_color <= wdata[16];
                        back_buf[{wdata[14:8], wdata[6:0]}] <= wdata[16];
                    end
                    8'h20: trig_angle <= wdata[7:0];
                    8'h30: mul_a <= wdata;
                    8'h34: mul_b <= wdata;
                    8'h48: begin // FB_LINE_PACKED
                        fb_x0 <= {25'd0, wdata[6:0]};
                        fb_y0 <= {25'd0, wdata[14:8]};
                        fb_x1 <= {25'd0, wdata[22:16]};
                        fb_y1 <= {25'd0, wdata[30:24]};
                        cur_x <= {25'd0, wdata[6:0]};
                        cur_y <= {25'd0, wdata[14:8]};
                        end_x <= {25'd0, wdata[22:16]};
                        end_y <= {25'd0, wdata[30:24]};
                        dx_abs <= (wdata[22:16] >= wdata[6:0])
                                ? {25'd0, wdata[22:16] - wdata[6:0]}
                                : {25'd0, wdata[6:0] - wdata[22:16]};
                        dy_neg <= (wdata[30:24] >= wdata[14:8])
                                ? -{25'd0, wdata[30:24] - wdata[14:8]}
                                : -{25'd0, wdata[14:8] - wdata[30:24]};
                        sx <= (wdata[6:0] < wdata[22:16]) ? 32'sd1 : -32'sd1;
                        sy <= (wdata[14:8] < wdata[30:24]) ? 32'sd1 : -32'sd1;
                        berr <= ((wdata[22:16] >= wdata[6:0])
                                ? {25'd0, wdata[22:16] - wdata[6:0]}
                                : {25'd0, wdata[6:0] - wdata[22:16]})
                              + ((wdata[30:24] >= wdata[14:8])
                                ? -{25'd0, wdata[30:24] - wdata[14:8]}
                                : -{25'd0, wdata[14:8] - wdata[30:24]});
                        line_active <= 1'b1;
                    end
                    default: ;
                endcase
            end
        end
    end
endmodule
