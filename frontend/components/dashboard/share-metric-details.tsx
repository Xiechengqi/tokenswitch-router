"use client";

import { Modal } from "@heroui/react";

export function MetricDetails({ heading, setOpen, children }: {
  heading: string;
  setOpen: (open: boolean) => void;
  children: React.ReactNode;
}) {
  return (
    <Modal.Backdrop isOpen onOpenChange={setOpen}>
      <Modal.Container placement="center">
        <Modal.Dialog className="max-h-[90dvh] w-[min(26rem,94vw)] max-w-none">
          <Modal.CloseTrigger />
          <Modal.Header>
            <Modal.Heading className="min-w-0 break-words pr-10">{heading}</Modal.Heading>
          </Modal.Header>
          <Modal.Body className="min-h-0 overflow-y-auto">
            <div className="grid min-w-0 gap-4 pt-2 text-sm text-foreground">{children}</div>
          </Modal.Body>
        </Modal.Dialog>
      </Modal.Container>
    </Modal.Backdrop>
  );
}
