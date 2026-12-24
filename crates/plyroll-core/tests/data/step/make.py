"""Writes the STEP test files and truth.json with OpenCascade (pip install cadquery).

truth.json holds, per file and face, the area, centroid and sorted edge lengths
as OpenCascade measures them, in mm, so the tests compare against another kernel.
"""
import json, math, os
import cadquery as cq
from OCP.BRepBuilderAPI import BRepBuilderAPI_NurbsConvert
from OCP.BRepGProp import BRepGProp
from OCP.GProp import GProp_GProps

HERE = os.path.dirname(os.path.abspath(__file__))
truth = {}


def nurbs(shape):
    return cq.Shape.cast(BRepBuilderAPI_NurbsConvert(shape.wrapped, True).Shape())


def note(name, shape, k=1.0):
    faces = []
    for f in shape.Faces():
        p = GProp_GProps()
        BRepGProp.SurfaceProperties_s(f.wrapped, p, 1e-9)
        c = p.CentreOfMass()
        lens = sorted(round(e.Length() * k, 5) for w in f.Wires() for e in w.Edges())
        faces.append(dict(kind=f.geomType(), area=p.Mass() * k * k, centroid=[c.X() * k, c.Y() * k, c.Z() * k], edges=lens))
    truth[name] = faces


def save(name, shape, unit="MM", k=1.0):
    note(name, shape, k)
    w = cq.Workplane(obj=shape)
    cq.exporters.export(w, os.path.join(HERE, name + ".step"), opt={"write_pcurves": False} if unit == "MM" else None, unit=unit) if unit == "MM" else inch(name, shape)


def inch(name, shape):
    from OCP.STEPControl import STEPControl_Writer, STEPControl_AsIs
    from OCP.Interface import Interface_Static
    w = STEPControl_Writer()
    Interface_Static.SetCVal_s("write.step.unit", "INCH")
    w.Transfer(shape.wrapped, STEPControl_AsIs)
    w.Write(os.path.join(HERE, name + ".step"))
    Interface_Static.SetCVal_s("write.step.unit", "MM")


# Asymmetric plate with holes and a spline edge.
def plate():
    return (cq.Workplane("XY").moveTo(0, 0).lineTo(300, 0).lineTo(300, 80).spline([(230, 130), (150, 110), (60, 160)], includeCurrent=True)
            .lineTo(0, 160).close().extrude(2).faces(">Z").workplane(origin=(0, 0)).pushPoints([(50, 50)]).hole(30)
            .faces(">Z").workplane(origin=(0, 0)).center(180, 45).slot2D(60, 20, 30).cutThruAll().val())


save("plate", plate())
save("plate_inch", plate(), "INCH")

# Quarter cylinder skin with a round window, and a full tube.
ring = cq.Workplane("XY").circle(100).circle(98).extrude(150).intersect(cq.Workplane("XY").box(100, 100, 150, centered=False))
sector = ring.cut(cq.Workplane("XZ").center(0, 60).circle(20).extrude(-300).rotate((0, 0, 0), (0, 0, 1), -40)).val()
save("sector", sector)
save("sector_nurbs", nurbs(sector))
save("tube", cq.Workplane("XY").circle(40).circle(38).extrude(200).val())

# Cone sector (120 deg) and a full cone.
save("cone", cq.Workplane("XZ").polyline([(50, 0), (100, 0), (60, 120), (10, 120)]).close().revolve(120, (0, 0, 0), (0, 1, 0)).val())

# L bracket: flange, bend and web; and a box corner with three bends.
L = (cq.Workplane("XZ").polyline([(0, 0), (120, 0), (120, 3), (3, 3), (3, 80), (0, 80)]).close().extrude(-200)
     .edges("|Y").edges("<X and <Z").fillet(13).edges("|Y").edges(cq.selectors.NearestToPointSelector((3, 100, 3))).fillet(10)
     .faces("<Z").workplane(origin=(0, 0, 0)).pushPoints([(70, -40)]).hole(24).val())
save("bracket", L)
save("corner", cq.Workplane("XY").box(100, 80, 60).edges("|Z or >Z").fillet(10).val())
# A flange along a curved line: does not lie flat.
save("curved_flange", cq.Workplane("XY").moveTo(100, 0).threePointArc((70.710678, 70.710678), (0, 100)).lineTo(0, 0).close().extrude(30).val())
# Spline section, extruded: curved in one direction only.
save("extruded", cq.Workplane("XZ").moveTo(0, 0).spline([(60, 25), (130, 10), (200, 40)], includeCurrent=True).lineTo(200, 45)
     .spline([(130, 15), (60, 30), (0, 5)], includeCurrent=True).close().extrude(-90).val())
# Curved in two directions.
save("dome", cq.Workplane("XY").sphere(80).intersect(cq.Workplane("XY").box(90, 90, 200, centered=(True, True, False))).val())
save("saddle", cq.Workplane(obj=cq.Face.makeSplineApprox([[cq.Vector(x, y, 0.004 * (x * x - y * y)) for y in range(-50, 51, 20)] for x in range(-50, 51, 20)])).val())

# Open surface model: a plane and a tangent quarter cylinder, no solid.
f1 = cq.Face.makePlane(90, 120, cq.Vector(60, 45, 0), cq.Vector(0, 0, 1))
arc = lambda y: cq.Edge.makeThreePointArc(cq.Vector(120, y, 0), cq.Vector(120 + 50 / math.sqrt(2), y, 50 - 50 / math.sqrt(2)), cq.Vector(170, y, 50))
save("surface", cq.Compound.makeCompound([f1, cq.Face.makeRuledSurface(arc(0), arc(90))]))

# The bracket written again after a design change: a Ø 30 hole, the rest the same.
# Faces and entity numbers come in another order.
L2 = (cq.Workplane("XZ").polyline([(3, 80), (0, 80), (0, 0), (120, 0), (120, 3), (3, 3)]).close().extrude(-200)
      .edges("|Y").edges(cq.selectors.NearestToPointSelector((3, 100, 3))).fillet(10).edges("|Y").edges("<X and <Z").fillet(13)
      .faces("<Z").workplane(origin=(0, 0, 0)).pushPoints([(70, -40)]).hole(30).val())
save("bracket_changed", L2)

# The plate twice, once turned: 0 deg and the side must follow the instance.
a = cq.Assembly(name="asm")
a.add(cq.Workplane(obj=plate()), name="left")
a.add(cq.Workplane(obj=plate()), name="right", loc=cq.Location(cq.Vector(500, 0, 40), cq.Vector(1, 1, 0), 90))
a.export(os.path.join(HERE, "assembly.step"))
note("assembly", a.toCompound())

json.dump(truth, open(os.path.join(HERE, "truth.json"), "w"), indent=0)
for n, f in truth.items():
    print(n, len(f), sorted({x["kind"] for x in f}))
