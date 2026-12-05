// SPDX-License-Identifier: GPL-3.0-only
#pragma once
#include <memory>
#include <stdexcept>
#include <string>

struct Shape {
  virtual ~Shape();
  virtual double area() const = 0;
};
struct Square : Shape {
  double side;
  explicit Square(double s) : side(s) {}
  double area() const override;
};
struct Circle : Shape {
  double r;
  explicit Circle(double r) : r(r) {}
  double area() const override;
};
struct ShapeError : std::runtime_error {
  int code;
  ShapeError(std::string what, int code);
};

std::unique_ptr<Shape> make_shape(const std::string& name, double size);
int deep_throw(int depth, int& destroyed);
