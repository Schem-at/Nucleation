module prefix4(input [3:0] a, b, output [3:0] seen);
    assign seen[0] = a[0] & b[0];
    genvar i;
    generate
        for (i = 1; i < 4; i = i + 1) begin : step
            assign seen[i] = seen[i-1] | (a[i] & b[i]);
        end
    endgenerate
endmodule
