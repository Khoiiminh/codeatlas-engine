import React from "react";
import { Badge } from "@/ui/badge";
import type { Props } from "./types";

export function Card(props: Props) {
    const Lazy = React.lazy(() => import("./lazy"));
    return (
        <div title="import('./not-a-site')">
            <Badge label={props.label} />
            <Lazy />
        </div>
    );
}
