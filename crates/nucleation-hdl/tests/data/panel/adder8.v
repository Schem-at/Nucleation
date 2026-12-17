module adder8(input [7:0] a, b, input cin, output [7:0] sum, output cout);
    assign {cout, sum} = {1'b0, a} + {1'b0, b} + cin;
endmodule
