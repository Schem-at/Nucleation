module ks8(input [7:0] a, b, input cin, output [7:0] sum, output cout);
  wire [7:0] g[0:3], p[0:3];
  assign p[0] = a ^ b;
  assign g[0] = (a & b) | {7'b0, p[0][0] & cin};
  genvar s,i;
  generate
    for (s=0; s<3; s=s+1) begin : stage
      for (i=0; i<8; i=i+1) begin : col
        if (i >= (1<<s)) begin
          assign g[s+1][i] = g[s][i] | (p[s][i] & g[s][i-(1<<s)]);
          assign p[s+1][i] = p[s][i] & p[s][i-(1<<s)];
        end else begin
          assign g[s+1][i] = g[s][i];
          assign p[s+1][i] = p[s][i];
        end
      end
    end
  endgenerate
  assign sum = p[0] ^ {g[3][6:0], cin};
  assign cout = g[3][7];
endmodule
