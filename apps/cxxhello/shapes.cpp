// SPDX-License-Identifier: GPL-3.0-only
// A second translation unit: classes, their type info and an exception type defined
// here, thrown here and caught in hello.cpp, so RTTI and unwinding cross files.
#include "shapes.h"

#include <stdexcept>
#include <string>

Shape::~Shape() = default;
double Square::area() const { return side * side; }
double Circle::area() const { return 3.0 * r * r; }

ShapeError::ShapeError(std::string what, int code) : std::runtime_error(std::move(what)), code(code) {}

std::unique_ptr<Shape> make_shape(const std::string& name, double size) {
  if (size < 0) throw ShapeError("negative size for " + name, 22);
  if (name == "square") return std::make_unique<Square>(size);
  if (name == "circle") return std::make_unique<Circle>(size);
  throw std::invalid_argument("no shape called " + name);
}

// Several frames deep, each with an object whose destructor must run while unwinding.
int deep_throw(int depth, int& destroyed) {
  struct Guard {
    int& n;
    ~Guard() { ++n; }
  } guard{destroyed};
  if (depth == 0) throw ShapeError("bottom", depth);
  return deep_throw(depth - 1, destroyed) + 1;
}
